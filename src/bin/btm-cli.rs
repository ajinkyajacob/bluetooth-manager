//! Console harness to exercise the Bluetooth backend without the GUI.
//!
//! Usage:
//!   btm-cli list [--watch <secs>] [--timeout <secs>]
//!   btm-cli connect <address|name substring>
//!   btm-cli disconnect <address|name substring>
//!   btm-cli audio-map
//!   btm-cli classic-probe <address>
//!   btm-cli scan <secs>        (nearby unpaired discovery)

use bluetooth_manager::model::*;
use bluetooth_manager::platform::{audio, classic, Backend, Cmd, Event};
use bluetooth_manager::store::Store;
use std::time::{Duration, Instant};

fn usage() -> ! {
    eprintln!(
        "usage:\n  btm-cli list [--watch <secs>] [--timeout <secs>]\n  btm-cli connect <address|name>\n  btm-cli disconnect <address|name>\n  btm-cli audio-map\n  btm-cli classic-probe <address>\n  btm-cli scan <secs>"
    );
    std::process::exit(2);
}

fn control_short(c: Control) -> &'static str {
    match c {
        Control::Audio => "audio",
        Control::Unsupported => "none",
        Control::LeGatt => "ble-gatt",
    }
}

fn print_devices(store: &Store) {
    println!(
        "{} device(s): {} connected, {} with audio",
        store.paired_count(),
        store.connected_count(),
        store.devices.iter().filter(|d| d.has_audio).count()
    );
    println!(
        "{:<17}  {:<28} {:<7} {:<9} {:<12} {:<5} {:<9} {:>6}  {}",
        "ADDRESS", "NAME", "LINK", "KIND", "STATE", "AUDIO", "CONTROL", "SIGNAL", "BATTERY"
    );
    for d in &store.devices {
        println!(
            "{:<17}  {:<28} {:<7} {:<9} {:<12} {:<5} {:<9} {:>6}  {}",
            d.address,
            truncate(&d.name, 28),
            d.transport.label(),
            d.kind.label(),
            if d.connected { "connected" } else { "disconnected" },
            if d.has_audio { "yes" } else { "no" },
            control_short(d.control()),
            d.signal.map(|s| s.to_string()).unwrap_or_default(),
            d.battery.map(|b| format!("{b}%")).unwrap_or_default(),
        );
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn describe_event(ev: &Event) -> String {
    match ev {
        Event::Upsert(r) => format!(
            "upsert {} {} connected={:?} paired={:?}",
            r.transport.label(),
            r.name,
            r.connected,
            r.paired
        ),
        Event::Patch(p) => {
            let mut parts = Vec::new();
            if !p.name.is_empty() {
                parts.push(format!("name={}", p.name));
            }
            if let Some(v) = p.connected {
                parts.push(format!("connected={v}"));
            }
            if let Some(v) = p.paired {
                parts.push(format!("paired={v}"));
            }
            if let Some(v) = p.present {
                parts.push(format!("present={v}"));
            }
            if let Some(v) = p.signal {
                parts.push(format!("signal={v}"));
            }
            if let Some(v) = p.battery {
                parts.push(format!("battery={v}"));
            }
            if let Some(v) = p.audio_override() {
                parts.push(format!("audio={v}"));
            }
            format!("update {} {}", p.transport.label(), parts.join(" "))
        }
        Event::Removed(id) => format!("removed {id}"),
        Event::EnumerationDone(t) => format!("{} enumeration complete", t.label()),
        Event::WatcherStopped(t) => format!("{} watcher stopped", t.label()),
        Event::AudioContainers(list) => format!("audio containers: {}", list.len()),
        Event::NearbyUpsert(n) => format!(
            "nearby {} {} {} signal={:?}",
            n.transport.label(),
            n.name,
            n.address,
            n.signal
        ),
        Event::NearbyRemoved(id) => format!("nearby removed {id}"),
        Event::Scanning(b) => format!("scanning={b}"),
        Event::ActionResult {
            name,
            action,
            ok,
            message,
            ..
        } => format!("ACTION {} {} ok={} {}", action.label(), name, ok, message),
        Event::Note(t) => format!("note: {t}"),
    }
}

trait AudioOverride {
    fn audio_override(&self) -> Option<bool> {
        None
    }
}
impl AudioOverride for RawDevice {}

fn parse_flag_u64(args: &[String], flag: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

fn positional(args: &[String]) -> Vec<&String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--watch" || a == "--timeout" || a == "--hold" {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a);
        i += 1;
    }
    out
}

fn wait_for_enumeration(backend: &Backend, store: &mut Store, timeout: Duration) -> bool {
    let start = Instant::now();
    let mut last_change = Instant::now();
    while start.elapsed() < timeout {
        if let Some(ev) = backend.recv_timeout(Duration::from_millis(100)) {
            store.apply(ev);
            last_change = Instant::now();
        }
        if (store.devices.len() > 0 && last_change.elapsed() > Duration::from_millis(2000))
            || store.enumeration_done()
        {
            return true;
        }
    }
    false
}

fn run_list(args: &[String]) {
    let watch = parse_flag_u64(args, "--watch");
    let timeout = parse_flag_u64(args, "--timeout").unwrap_or(25);
    let backend = Backend::spawn(|| {});
    let mut store = Store::new();
    let start = Instant::now();
    let done = wait_for_enumeration(&backend, &mut store, Duration::from_secs(timeout));
    println!(
        "(enumeration classic_done={} le_done={} complete={} after {:.1}s)",
        store.classic_done,
        store.le_done,
        done,
        start.elapsed().as_secs_f32()
    );
    if let Some(m) = &store.message {
        println!("(note: {})", m.text);
    }
    print_devices(&store);
    if let Some(secs) = watch {
        println!("watching for {secs}s of live changes (Ctrl+C to stop)...");
        let mut count = 0usize;
        let watch_start = Instant::now();
        while watch_start.elapsed() < Duration::from_secs(secs) {
            if let Some(ev) = backend.recv_timeout(Duration::from_millis(200)) {
                let text = describe_event(&ev);
                let changed = store.apply(ev);
                if changed {
                    count += 1;
                    println!("[+{:.1}s] {text}", watch_start.elapsed().as_secs_f32());
                }
            }
        }
        println!("--- after watch ({count} events) ---");
        print_devices(&store);
    }
}

fn find_device(store: &Store, target: &str) -> Option<Device> {
    let norm = normalize_address(target);
    if let Some(d) = store.devices.iter().find(|d| d.address == norm) {
        return Some(d.clone());
    }
    let needle = target.to_lowercase();
    store
        .devices
        .iter()
        .find(|d| d.name.to_lowercase().contains(&needle) || d.aep_id.to_lowercase().contains(&needle))
        .cloned()
}

fn run_action(args: &[String], action: Action) {
    let pos = positional(args);
    let Some(target) = pos.first() else { usage() };
    let backend = Backend::spawn(|| {});
    let mut store = Store::new();
    wait_for_enumeration(&backend, &mut store, Duration::from_secs(25));
    let Some(dev) = find_device(&store, target) else {
        eprintln!("device not found: {target}");
        print_devices(&store);
        std::process::exit(1);
    };
    println!(
        "{} -> {} ({}), connected={}, kind={}, control={:?}, has_audio={}, container={:?}",
        action.label(),
        dev.name,
        dev.address,
        dev.connected,
        dev.kind.label(),
        dev.control(),
        dev.has_audio,
        dev.container_id
    );
    match action {
        Action::Connect => backend.send(Cmd::Connect(dev.clone())),
        Action::Disconnect => backend.send(Cmd::Disconnect(dev.clone())),
    }
    let start = Instant::now();
    let mut got_result = false;
    while !got_result && start.elapsed() < Duration::from_secs(60) {
        if let Some(ev) = backend.recv_timeout(Duration::from_millis(250)) {
            let is_action = matches!(ev, Event::ActionResult { .. });
            let text = describe_event(&ev);
            if matches!(ev, Event::Patch(_) | Event::Upsert(_)) || is_action {
                println!("[{:.1}s] {text}", start.elapsed().as_secs_f32());
            }
            store.apply(ev);
            if is_action {
                got_result = true;
            }
        }
    }
    if !got_result {
        eprintln!("timeout waiting for action result");
    }
    // Give Windows a moment to push status updates.
    let settle = Instant::now();
    let settle_secs = parse_flag_u64(args, "--hold").unwrap_or(3);
    while settle.elapsed() < Duration::from_secs(settle_secs) {
        if let Some(ev) = backend.recv_timeout(Duration::from_millis(200)) {
            let text = describe_event(&ev);
            if matches!(ev, Event::Patch(_) | Event::Upsert(_)) {
                println!("[+{:.1}s] {text}", settle.elapsed().as_secs_f32());
            }
            store.apply(ev);
        }
    }
    print_devices(&store);
}

fn run_audio_map() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitialize(None);
    }
    match audio::audio_containers() {
        Ok(set) => {
            println!("{} audio container(s):", set.len());
            for c in set {
                let names = audio::endpoint_names(&c);
                println!("  {c}: {names:?}");
            }
        }
        Err(e) => eprintln!("audio_containers failed: {e}"),
    }
}

fn run_classic_probe(args: &[String]) {
    let pos = positional(args);
    let Some(addr) = pos.first() else { usage() };
    match classic::describe(addr) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("classic probe failed: {e}"),
    }
}

fn run_scan(args: &[String]) {
    let secs = parse_flag_u64(args, "--watch")
        .or_else(|| positional(args).first().and_then(|s| s.parse().ok()))
        .unwrap_or(10);
    let backend = Backend::spawn(|| {});
    let mut store = Store::new();
    backend.send(Cmd::StartScan);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        if let Some(ev) = backend.recv_timeout(Duration::from_millis(200)) {
            let text = describe_event(&ev);
            let relevant = matches!(
                ev,
                Event::NearbyUpsert(_) | Event::NearbyRemoved(_) | Event::Scanning(_) | Event::Note(_)
            );
            store.apply(ev);
            if relevant {
                println!("[{:.1}s] {text}", start.elapsed().as_secs_f32());
            }
        }
    }
    println!("--- nearby devices ({}) ---", store.nearby.len());
    for n in &store.nearby {
        println!(
            "  {:<17} {:<28} {:<7} {:<9} signal={:?} aep={}",
            n.address,
            n.name,
            n.transport.label(),
            n.kind.label(),
            n.signal,
            n.aep_id
        );
    }
    backend.send(Cmd::StopScan);
    std::thread::sleep(Duration::from_millis(500));
}

fn run_unpair(args: &[String]) {
    let pos = positional(args);
    let Some(target) = pos.first() else { usage() };
    let backend = Backend::spawn(|| {});
    let mut store = Store::new();
    wait_for_enumeration(&backend, &mut store, Duration::from_secs(25));
    let Some(dev) = find_device(&store, target) else {
        eprintln!("device not found: {target}");
        print_devices(&store);
        std::process::exit(1);
    };
    println!("Unpair -> {} ({}) aep={}", dev.name, dev.address, dev.aep_id);
    backend.send(Cmd::Unpair(dev));
    let start = Instant::now();
    let mut done = false;
    while !done && start.elapsed() < Duration::from_secs(30) {
        if let Some(ev) = backend.recv_timeout(Duration::from_millis(250)) {
            let is_action = matches!(ev, Event::ActionResult { .. });
            if is_action {
                println!("{}", describe_event(&ev));
            }
            store.apply(ev);
            if is_action {
                done = true;
            }
        }
    }
    if !done {
        eprintln!("timeout waiting for unpair result");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { usage() };
    let rest = &args[1..];
    match cmd.as_str() {
        "list" | "watch" => run_list(rest),
        "connect" => run_action(rest, Action::Connect),
        "disconnect" => run_action(rest, Action::Disconnect),
        "audio-map" => run_audio_map(),
        "classic-probe" => run_classic_probe(rest),
        "unpair" => run_unpair(rest),
        "scan" => run_scan(rest),
        "pair" => {
            let p = positional(rest);
            let Some(id) = p.first() else { usage() };
            let id = (*id).clone();
            let h = std::thread::spawn(move || {
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitialize(None);
                }
                bluetooth_manager::platform::winrt::pair_device(&id)
            });
            match h.join() {
                Ok(Ok(m)) => println!("pair ok: {m}"),
                Ok(Err(e)) => println!("pair failed: {e}"),
                Err(_) => println!("pair thread panicked"),
            }
        }
        "audio-debug" => {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitialize(None);
            }
            let p = positional(rest);
            let Some(c) = p.first() else { usage() };
            for line in audio::debug_container(c) {
                println!("{line}");
            }
        }
        "-h" | "--help" | "help" => usage(),
        other => {
            eprintln!("unknown command: {other}");
            usage();
        }
    }
}
