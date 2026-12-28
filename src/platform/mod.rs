//! Windows Bluetooth backend.
//!
//! Threads:
//! - two paired-device watchers (Classic and BLE) that stream `Added`,
//!   `Updated` (live `IsConnected`, signal, presence, ...) and `Removed`
//!   events from WinRT into the UI event channel;
//! - one command worker that executes connect/disconnect/pair/unpair/refresh
//!   and nearby scanning;
//! - a short-lived scan thread while "Scan" is active.

pub mod audio;
pub mod classic;
pub mod winrt;

use crate::model::*;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Commands sent from the UI/CLI to the backend.
#[derive(Clone, Debug)]
pub enum Cmd {
    Connect(Device),
    Disconnect(Device),
    Pair(NearbyDevice),
    Unpair(Device),
    Refresh,
    StartScan,
    StopScan,
}

/// Events sent from the backend to the UI/CLI.
#[derive(Clone, Debug)]
pub enum Event {
    Upsert(RawDevice),
    Patch(RawDevice),
    Removed(String),
    EnumerationDone(Transport),
    WatcherStopped(Transport),
    AudioContainers(Vec<String>),
    NearbyUpsert(NearbyDevice),
    NearbyRemoved(String),
    Scanning(bool),
    ActionResult {
        address: String,
        name: String,
        action: Action,
        ok: bool,
        message: String,
    },
    Note(String),
}

/// Event emitter shared with watcher callbacks. The wake callback makes the
/// GUI repaint as soon as an event arrives.
#[derive(Clone)]
pub struct Sink {
    tx: Arc<Mutex<Sender<Event>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Sink {
    pub fn emit(&self, event: Event) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(event);
        }
        (self.wake)();
    }
}

/// Handle to the Bluetooth backend.
pub struct Backend {
    cmd_tx: Sender<Cmd>,
    ev_rx: Receiver<Event>,
}

impl Backend {
    /// Start the backend threads. `wake` is called whenever an event is
    /// queued (for egui this is `ctx.request_repaint()`).
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Backend {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (ev_tx, ev_rx) = mpsc::channel::<Event>();
        let sink = Sink {
            tx: Arc::new(Mutex::new(ev_tx)),
            wake: Arc::new(wake),
        };

        let mut watchers: HashMap<Transport, Sender<WatcherCmd>> = HashMap::new();
        for transport in [Transport::Classic, Transport::Le] {
            let (ctl_tx, ctl_rx) = mpsc::channel::<WatcherCmd>();
            let s = sink.clone();
            let _ = thread::Builder::new()
                .name(format!("bt-watcher-{}", transport.label()))
                .spawn(move || watcher_thread(transport, s, ctl_rx));
            watchers.insert(transport, ctl_tx);
        }

        let s = sink.clone();
        let _ = thread::Builder::new()
            .name("bt-commands".into())
            .spawn(move || command_loop(cmd_rx, s, watchers));

        Backend { cmd_tx, ev_rx }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.ev_rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
        self.ev_rx.recv_timeout(timeout).ok()
    }
}

enum WatcherCmd {
    Restart,
}

fn init_apartment() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitialize(None);
    }
}

fn watcher_thread(transport: Transport, sink: Sink, ctl: Receiver<WatcherCmd>) {
    init_apartment();
    let watcher = match winrt::create_paired_watcher(transport) {
        Ok(w) => w,
        Err(e) => {
            log::error!("create {} watcher: {e}", transport.label());
            sink.emit(Event::Note(format!(
                "Failed to watch {} devices: {e}",
                transport.label()
            )));
            return;
        }
    };
    winrt::register_paired_watcher(&watcher, transport, sink.clone());
    if let Err(e) = watcher.Start() {
        log::error!("start {} watcher: {e}", transport.label());
        sink.emit(Event::Note(format!(
            "Failed to start {} watcher: {e}",
            transport.label()
        )));
        return;
    }
    loop {
        match ctl.recv_timeout(Duration::from_millis(250)) {
            Ok(WatcherCmd::Restart) => {
                log::info!("restarting {} watcher", transport.label());
                let _ = watcher.Stop();
                thread::sleep(Duration::from_millis(350));
                if let Err(e) = watcher.Start() {
                    log::warn!("restart {} watcher: {e}", transport.label());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let _ = watcher.Stop();
                break;
            }
        }
    }
}

fn emit_audio_containers(sink: &Sink) {
    match audio::audio_containers() {
        Ok(set) => sink.emit(Event::AudioContainers(set.into_iter().collect())),
        Err(e) => log::warn!("enumerate audio containers: {e}"),
    }
}

fn do_connect(dev: &Device, holds: &mut HashMap<u64, winrt::GattHold>) -> Result<String, String> {
    match dev.control() {
        Control::Audio => {
            let cid = dev
                .container_id
                .clone()
                .ok_or_else(|| "Missing device container id".to_string())?;
            let n = audio::send_oneshot(&cid, true)?;
            Ok(format!("Audio reconnect requested on {n} endpoint(s)"))
        }
        Control::Unsupported => {
            Err("Windows does not expose a safe manual connect for this device class; use Windows Settings or the device's own button".into())
        }
        Control::LeGatt => winrt::gatt_connect(&dev.address, holds),
    }
}

fn do_disconnect(dev: &Device, holds: &mut HashMap<u64, winrt::GattHold>) -> Result<String, String> {
    match dev.control() {
        Control::Audio => {
            let cid = dev
                .container_id
                .clone()
                .ok_or_else(|| "Missing device container id".to_string())?;
            let n = audio::send_oneshot(&cid, false)?;
            Ok(format!("Audio disconnect requested on {n} endpoint(s)"))
        }
        Control::Unsupported => {
            Err("Windows does not expose a safe manual disconnect for this device class; turn the device off or use Windows Settings".into())
        }
        Control::LeGatt => winrt::gatt_disconnect(&dev.address, holds),
    }
}

fn command_loop(rx: Receiver<Cmd>, sink: Sink, watchers: HashMap<Transport, Sender<WatcherCmd>>) {
    init_apartment();
    let mut holds: HashMap<u64, winrt::GattHold> = HashMap::new();
    let mut scan_cancel: Option<Sender<()>> = None;

    emit_audio_containers(&sink);

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Connect(dev) => {
                log::info!("connect {} ({})", dev.name, dev.address);
                let result = do_connect(&dev, &mut holds);
                emit_result(&sink, &dev.name, &dev.address, Action::Connect, result);
            }
            Cmd::Disconnect(dev) => {
                log::info!("disconnect {} ({})", dev.name, dev.address);
                let result = do_disconnect(&dev, &mut holds);
                emit_result(&sink, &dev.name, &dev.address, Action::Disconnect, result);
            }
            Cmd::Pair(nearby) => {
                log::info!("pair {} ({})", nearby.name, nearby.aep_id);
                let result = winrt::pair_device(&nearby.aep_id);
                let ok = result.is_ok();
                emit_result(&sink, &nearby.name, &nearby.address, Action::Connect, result);
                if ok {
                    sink.emit(Event::NearbyRemoved(nearby.aep_id));
                    // Tell the paired watchers to re-enumerate.
                    for tx in watchers.values() {
                        let _ = tx.send(WatcherCmd::Restart);
                    }
                }
            }
            Cmd::Unpair(dev) => {
                log::info!("unpair {} ({})", dev.name, dev.aep_id);
                let result = winrt::unpair_device(&dev.aep_id);
                let ok = result.is_ok();
                emit_result(&sink, &dev.name, &dev.address, Action::Disconnect, result);
                if ok {
                    for tx in watchers.values() {
                        let _ = tx.send(WatcherCmd::Restart);
                    }
                }
            }
            Cmd::Refresh => {
                log::info!("refresh");
                for tx in watchers.values() {
                    let _ = tx.send(WatcherCmd::Restart);
                }
                emit_audio_containers(&sink);
                sink.emit(Event::Note("Refreshing devices…".to_string()));
            }
            Cmd::StartScan => {
                if scan_cancel.is_none() {
                    let (cancel_tx, cancel_rx) = mpsc::channel::<()>();
                    let s = sink.clone();
                    let _ = thread::Builder::new()
                        .name("bt-nearby-scan".into())
                        .spawn(move || scan_thread(s, cancel_rx));
                    scan_cancel = Some(cancel_tx);
                    sink.emit(Event::Scanning(true));
                }
            }
            Cmd::StopScan => {
                if let Some(tx) = scan_cancel.take() {
                    let _ = tx.send(());
                }
            }
        }
    }
}

fn emit_result(
    sink: &Sink,
    name: &str,
    address: &str,
    action: Action,
    result: Result<String, String>,
) {
    let (ok, message) = match result {
        Ok(m) => (true, m),
        Err(e) => (false, e),
    };
    let text = if ok {
        format!("{name}: {message}")
    } else {
        format!("{name}: {message}")
    };
    sink.emit(Event::ActionResult {
        address: address.to_string(),
        name: name.to_string(),
        action,
        ok,
        message: text,
    });
}

fn scan_thread(sink: Sink, stop: Receiver<()>) {
    init_apartment();
    let mut watchers = Vec::new();
    for transport in [Transport::Classic, Transport::Le] {
        match winrt::create_unpaired_watcher(transport) {
            Ok(w) => {
                winrt::register_unpaired_watcher(&w, transport, sink.clone());
                if let Err(e) = w.Start() {
                    sink.emit(Event::Note(format!(
                        "Nearby scan ({}): {e}",
                        transport.label()
                    )));
                } else {
                    watchers.push(w);
                }
            }
            Err(e) => sink.emit(Event::Note(format!(
                "Nearby scan ({}): {e}",
                transport.label()
            ))),
        }
    }
    loop {
        match stop.recv_timeout(Duration::from_millis(200)) {
            Ok(()) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for w in &watchers {
        let _ = w.Stop();
    }
    sink.emit(Event::Scanning(false));
    sink.emit(Event::Note("Nearby scan stopped".to_string()));
}
