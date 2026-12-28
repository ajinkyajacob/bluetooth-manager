//! UI-facing state: folds backend events into the merged device list.

use crate::model::*;
use crate::platform::Event;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub ok: bool,
    pub text: String,
}

#[derive(Default)]
pub struct Store {
    /// Raw AEP observations keyed by AEP device id.
    pub raw: BTreeMap<String, RawDevice>,
    /// Container ids that own at least one Windows audio endpoint.
    pub audio_containers: BTreeSet<String>,
    /// Merged, sorted device list.
    pub devices: Vec<Device>,
    /// Nearby (unpaired) devices found while scanning.
    pub nearby: Vec<NearbyDevice>,
    pub scanning: bool,
    pub classic_done: bool,
    pub le_done: bool,
    /// `address|action` keys for actions in flight.
    pub pending: BTreeSet<String>,
    pub message: Option<Message>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enumeration_done(&self) -> bool {
        self.classic_done && self.le_done
    }

    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Upsert(raw) => {
                if raw.aep_id.is_empty() {
                    return false;
                }
                self.raw.insert(raw.aep_id.clone(), raw);
                self.recompute();
                true
            }
            Event::Patch(patch) => {
                if patch.aep_id.is_empty() {
                    return false;
                }
                match self.raw.get_mut(&patch.aep_id) {
                    Some(existing) => existing.apply_patch(&patch),
                    None => {
                        let mut fresh = patch.clone();
                        fresh.paired = Some(true);
                        self.raw.insert(fresh.aep_id.clone(), fresh);
                    }
                }
                self.recompute();
                true
            }
            Event::Removed(aep_id) => {
                let changed = self.raw.remove(&aep_id).is_some();
                if changed {
                    self.recompute();
                }
                changed
            }
            Event::EnumerationDone(t) => {
                match t {
                    Transport::Classic => self.classic_done = true,
                    Transport::Le => self.le_done = true,
                }
                true
            }
            Event::WatcherStopped(t) => {
                match t {
                    Transport::Classic => self.classic_done = false,
                    Transport::Le => self.le_done = false,
                }
                true
            }
            Event::AudioContainers(list) => {
                let set: BTreeSet<String> = list
                    .into_iter()
                    .map(|c| c.trim_matches(['{', '}']).to_uppercase())
                    .collect();
                if set != self.audio_containers {
                    self.audio_containers = set;
                    self.recompute();
                    true
                } else {
                    false
                }
            }
            Event::NearbyUpsert(n) => {
                if let Some(existing) = self.nearby.iter_mut().find(|d| d.aep_id == n.aep_id) {
                    if *existing != n {
                        *existing = n;
                        self.sort_nearby();
                        return true;
                    }
                    return false;
                }
                self.nearby.push(n);
                self.sort_nearby();
                true
            }
            Event::NearbyRemoved(aep_id) => {
                let before = self.nearby.len();
                self.nearby.retain(|d| d.aep_id != aep_id);
                self.nearby.len() != before
            }
            Event::Scanning(flag) => {
                self.scanning = flag;
                if !flag {
                    self.nearby.clear();
                }
                true
            }
            Event::ActionResult {
                address,
                name,
                action,
                ok,
                message,
                ..
            } => {
                self.pending.remove(&pending_key(&address, action));
                self.message = Some(Message {
                    ok,
                    text: message.clone(),
                });
                log::info!(
                    "action {} {} -> ok={} {}",
                    action.label(),
                    name,
                    ok,
                    message
                );
                true
            }
            Event::Note(text) => {
                self.message = Some(Message { ok: true, text });
                true
            }
        }
    }

    pub fn recompute(&mut self) {
        self.devices = merge_devices(self.raw.values(), &self.audio_containers);
    }

    fn sort_nearby(&mut self) {
        self.nearby.sort_by(|a, b| {
            (
                if a.signal.unwrap_or(i32::MIN) < 0 {
                    a.signal.unwrap_or(i32::MIN)
                } else {
                    a.signal.unwrap_or(i32::MIN)
                },
                a.name.to_lowercase(),
            )
                .cmp(&(
                    if b.signal.unwrap_or(i32::MIN) < 0 {
                        b.signal.unwrap_or(i32::MIN)
                    } else {
                        b.signal.unwrap_or(i32::MIN)
                    },
                    b.name.to_lowercase(),
                ))
        });
    }

    pub fn device_by_address(&self, address: &str) -> Option<&Device> {
        let a = normalize_address(address);
        self.devices.iter().find(|d| d.address == a)
    }

    pub fn connected_count(&self) -> usize {
        self.devices.iter().filter(|d| d.connected).count()
    }

    pub fn paired_count(&self) -> usize {
        self.devices.len()
    }

    pub fn mark_pending(&mut self, address: &str, action: Action) {
        self.pending.insert(pending_key(address, action));
    }

    pub fn is_pending(&self, address: &str, action: Action) -> bool {
        self.pending.contains(&pending_key(address, action))
    }
}

pub fn pending_key(address: &str, action: Action) -> String {
    format!(
        "{}|{}",
        normalize_address(address),
        action.label().to_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(aep: &str, transport: Transport, name: &str, addr: &str) -> RawDevice {
        RawDevice {
            aep_id: aep.into(),
            transport,
            name: name.into(),
            address: addr.into(),
            paired: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn upsert_patch_remove_flow() {
        let mut store = Store::new();
        let mut d = raw(
            "Bluetooth#a-88:92:cc:d0:f3:81",
            Transport::Classic,
            "LE-WH-CH720N",
            "88:92:cc:d0:f3:81",
        );
        d.connected = Some(false);
        d.container_id = Some("FA656A10-7F0D-5A6A-8DBB-6BD677122556".into());
        assert!(store.apply(Event::Upsert(d)));
        assert_eq!(store.devices.len(), 1);
        assert!(!store.devices[0].connected);
        assert_eq!(store.devices[0].kind, DeviceKind::Audio); // name heuristic

        let audio: BTreeSet<String> = ["fa656a10-7f0d-5a6a-8dbb-6bd677122556".to_string()]
            .into_iter()
            .collect();
        assert!(store.apply(Event::AudioContainers(audio.into_iter().collect())));
        assert!(store.devices[0].has_audio);

        // A patch only flips what it reports.
        let patch = RawDevice {
            aep_id: "Bluetooth#a-88:92:cc:d0:f3:81".into(),
            connected: Some(true),
            signal: Some(-40),
            ..Default::default()
        };
        assert!(store.apply(Event::Patch(patch)));
        assert!(store.devices[0].connected);
        assert_eq!(store.devices[0].signal, Some(-40));
        assert_eq!(store.connected_count(), 1);

        assert!(store.apply(Event::Removed(
            "Bluetooth#a-88:92:cc:d0:f3:81".into()
        )));
        assert!(store.devices.is_empty());
        assert_eq!(store.connected_count(), 0);
    }

    #[test]
    fn enumeration_flags() {
        let mut store = Store::new();
        assert!(!store.enumeration_done());
        store.apply(Event::EnumerationDone(Transport::Classic));
        assert!(!store.enumeration_done());
        store.apply(Event::EnumerationDone(Transport::Le));
        assert!(store.enumeration_done());
        store.apply(Event::WatcherStopped(Transport::Le));
        assert!(!store.le_done);
    }

    #[test]
    fn action_results_clear_pending_and_set_message() {
        let mut store = Store::new();
        store.mark_pending("88:92:CC:D0:F3:81", Action::Connect);
        assert!(store.is_pending("88:92:cc:d0:f3:81", Action::Connect));
        assert!(!store.is_pending("88:92:cc:d0:f3:81", Action::Disconnect));
        store.apply(Event::ActionResult {
            address: "88:92:cc:d0:f3:81".into(),
            name: "LE-WH-CH720N".into(),
            action: Action::Connect,
            ok: true,
            message: "Audio reconnect requested on 2 endpoint(s)".into(),
        });
        assert!(!store.is_pending("88:92:cc:d0:f3:81", Action::Connect));
        let msg = store.message.as_ref().unwrap();
        assert!(msg.ok);
        assert!(msg.text.contains("reconnect"));
    }

    #[test]
    fn nearby_and_scan_state() {
        let mut store = Store::new();
        store.apply(Event::Scanning(true));
        store.apply(Event::NearbyUpsert(NearbyDevice {
            aep_id: "n1".into(),
            name: "Buds".into(),
            address: "01:02:03:04:05:06".into(),
            transport: Transport::Le,
            kind: DeviceKind::Audio,
            signal: Some(-55),
        }));
        store.apply(Event::NearbyUpsert(NearbyDevice {
            aep_id: "n2".into(),
            name: "Aaa".into(),
            address: "01:02:03:04:05:07".into(),
            transport: Transport::Classic,
            kind: DeviceKind::Phone,
            signal: Some(-70),
        }));
        assert_eq!(store.nearby.len(), 2);
        assert_eq!(store.nearby[0].name, "Aaa"); // strongest signal first
        store.apply(Event::NearbyRemoved("n2".into()));
        assert_eq!(store.nearby.len(), 1);
        store.apply(Event::Scanning(false));
        assert!(store.nearby.is_empty());
        assert!(!store.scanning);
    }

    #[test]
    fn note_sets_message() {
        let mut store = Store::new();
        store.apply(Event::Note("hello".into()));
        assert_eq!(store.message.as_ref().unwrap().text, "hello");
    }
}
