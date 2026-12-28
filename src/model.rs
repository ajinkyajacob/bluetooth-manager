//! Pure data model and logic for Bluetooth Manager.
//!
//! Everything in this module is free of OS calls so it can be unit tested on
//! any platform (and on Windows without any Bluetooth hardware).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Classic Bluetooth protocol GUID used in WinRT AEP property queries.
pub const PROTOCOL_CLASSIC: &str = "e0cbf06c-cd8b-4647-bb8a-263b43f0f974";
/// Bluetooth Low Energy (GATT) protocol GUID used in WinRT AEP queries.
pub const PROTOCOL_LE: &str = "bb7bb05e-5972-42b5-94fc-76eaa7084d49";

/// Property key string for the PnP device battery percentage.
pub const BATTERY_PROPERTY_KEY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";

/// Which Bluetooth protocol/radio a device was observed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Classic,
    Le,
}

impl Default for Transport {
    fn default() -> Self {
        Transport::Classic
    }
}

impl Transport {
    pub fn label(self) -> &'static str {
        match self {
            Transport::Classic => "Classic",
            Transport::Le => "BLE",
        }
    }

    pub fn protocol_id(self) -> &'static str {
        match self {
            Transport::Classic => PROTOCOL_CLASSIC,
            Transport::Le => PROTOCOL_LE,
        }
    }

    /// Infer the transport from a WinRT AEP device id.
    pub fn from_aep_id(aep_id: &str) -> Transport {
        if aep_id.starts_with("BluetoothLE#") {
            Transport::Le
        } else {
            Transport::Classic
        }
    }
}

/// High level category of a Bluetooth device, used for grouping and icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Audio,
    Phone,
    Gamepad,
    Remote,
    Input,
    Wearable,
    Computer,
    Imaging,
    Network,
    Toy,
    Health,
    #[default]
    Other,
}

impl DeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Audio => "Audio",
            DeviceKind::Phone => "Phone",
            DeviceKind::Gamepad => "Gamepad",
            DeviceKind::Remote => "Remote",
            DeviceKind::Input => "Input",
            DeviceKind::Wearable => "Wearable",
            DeviceKind::Computer => "Computer",
            DeviceKind::Imaging => "Imaging",
            DeviceKind::Network => "Network",
            DeviceKind::Toy => "Toy",
            DeviceKind::Health => "Health",
            DeviceKind::Other => "Other",
        }
    }
}

/// Map a Bluetooth Class-of-Device (major, minor) pair to a device kind.
/// Returns `None` when the major class is 0 ("miscellaneous"/unset), which is
/// common for dual-mode devices and for BLE-only entries.
pub fn kind_from_cod(major: u16, minor: u16) -> Option<DeviceKind> {
    Some(match major {
        0 => return None,
        1 => DeviceKind::Computer,
        2 => DeviceKind::Phone,
        3 => DeviceKind::Network,
        4 => DeviceKind::Audio,
        5 => match minor {
            1 | 2 => DeviceKind::Gamepad,
            3 => DeviceKind::Remote,
            _ => DeviceKind::Input,
        },
        6 => DeviceKind::Imaging,
        7 => DeviceKind::Wearable,
        8 => DeviceKind::Toy,
        9 => DeviceKind::Health,
        _ => DeviceKind::Other,
    })
}

/// Decode a Bluetooth appearance value.
///
/// The WinRT property `System.Devices.Aep.Bluetooth.Le.Appearance.Category`
/// may report either the full 16-bit appearance value (category in bits 15..6,
/// subcategory in bits 5..0) or just the category. Both are handled here.
pub fn kind_from_appearance(appearance: u16) -> Option<DeviceKind> {
    if appearance == 0 {
        return None;
    }
    // Values <= 0x3F are a bare category; larger values are the full
    // (category << 6) | subcategory encoding.
    let (category, sub) = if appearance <= 0x3F {
        (appearance, 0u16)
    } else {
        (appearance >> 6, appearance & 0x3F)
    };
    Some(match category {
        1 => DeviceKind::Phone,
        2 => DeviceKind::Computer,
        3 | 4 => DeviceKind::Wearable,
        5 => DeviceKind::Imaging,
        6 => DeviceKind::Remote,
        7 => DeviceKind::Wearable,
        8 => DeviceKind::Other,
        9 => DeviceKind::Other,
        10 => DeviceKind::Audio,
        11 => DeviceKind::Input,
        15 => {
            if sub == 4 {
                DeviceKind::Gamepad
            } else {
                DeviceKind::Input
            }
        }
        _ => DeviceKind::Other,
    })
}

/// Best-effort kind detection from the device name, used only when neither
/// Class-of-Device nor appearance tells us anything.
pub fn kind_from_name(name: &str) -> Option<DeviceKind> {
    let n = name.to_lowercase();
    if n.is_empty() {
        return None;
    }
    const AUDIO_HINTS: &[&str] = &[
        "headphone", "headset", "earbud", "buds", "airpods", "speaker", "soundbar", "audio",
        "beats", "jabra", "bose", "sennheiser", "soundcore", "wh-", "wf-", "freebuds", "edifier",
        "anc", "xm4", "xm5", "quietcomfort",
    ];
    const PHONE_HINTS: &[&str] = &["phone", " ultra", "pixel", "galaxy", "oneplus", "sm-"];
    const GAMEPAD_HINTS: &[&str] = &["gamepad", "dualshock", "dualsense", "xbox wireless"];
    const INPUT_HINTS: &[&str] = &["mouse", "keyboard", "trackball", "ergo", "trackpad"];
    let has = |hints: &[&str]| hints.iter().any(|h| n.contains(h));
    if has(AUDIO_HINTS) {
        return Some(DeviceKind::Audio);
    }
    if has(PHONE_HINTS) {
        return Some(DeviceKind::Phone);
    }
    if has(GAMEPAD_HINTS) {
        return Some(DeviceKind::Gamepad);
    }
    if n.contains("controller") {
        return Some(DeviceKind::Gamepad);
    }
    if has(INPUT_HINTS) {
        return Some(DeviceKind::Input);
    }
    None
}

/// Normalize a Bluetooth address to lowercase `aa:bb:cc:dd:ee:ff`.
pub fn normalize_address(addr: &str) -> String {
    let cleaned: String = addr
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_lowercase();
    if cleaned.len() != 12 {
        return addr.trim().to_lowercase();
    }
    let mut out = String::with_capacity(17);
    for (i, chunk) in cleaned.as_bytes().chunks(2).enumerate() {
        if i > 0 {
            out.push(':');
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or("00"));
    }
    out
}

/// Convert an `aa:bb:cc:dd:ee:ff` address into the 48-bit integer WinRT
/// expects for `FromBluetoothAddressAsync`.
pub fn address_to_u64(addr: &str) -> Option<u64> {
    let hex: String = addr.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 {
        return None;
    }
    u64::from_str_radix(&hex, 16).ok()
}

/// Extract the address from an AEP device id. The trailing `-xx:xx:...` part
/// is the remote address.
pub fn address_from_aep_id(aep_id: &str) -> Option<String> {
    let idx = aep_id.rfind('-')?;
    let tail = &aep_id[idx + 1..];
    let candidate = normalize_address(tail);
    if candidate.len() == 17 && candidate.bytes().filter(|b| *b == b':').count() == 5 {
        Some(candidate)
    } else {
        None
    }
}

/// A raw observation of one AEP (association endpoint) as reported by Windows.
/// Used both as a full snapshot (`Added`) and as a patch (`Updated`): `None`
/// means "not reported in this update".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawDevice {
    pub aep_id: String,
    pub transport: Transport,
    pub name: String,
    pub address: String,
    pub connected: Option<bool>,
    pub paired: Option<bool>,
    pub present: Option<bool>,
    pub signal: Option<i32>,
    pub battery: Option<u8>,
    pub cod_major: Option<u16>,
    pub cod_minor: Option<u16>,
    pub appearance: Option<u16>,
    pub container_id: Option<String>,
    pub can_pair: Option<bool>,
}

impl RawDevice {
    /// Apply a patch (an `Updated` observation) in place. Empty strings and
    /// `None` fields in the patch leave the existing value untouched.
    pub fn apply_patch(&mut self, patch: &RawDevice) {
        if !patch.name.is_empty() {
            self.name = patch.name.clone();
        }
        if !patch.address.is_empty() {
            self.address = patch.address.clone();
        }
        if patch.connected.is_some() {
            self.connected = patch.connected;
        }
        if patch.paired.is_some() {
            self.paired = patch.paired;
        }
        if patch.present.is_some() {
            self.present = patch.present;
        }
        if patch.signal.is_some() {
            self.signal = patch.signal;
        }
        if patch.battery.is_some() {
            self.battery = patch.battery;
        }
        if patch.cod_major.is_some() {
            self.cod_major = patch.cod_major;
        }
        if patch.cod_minor.is_some() {
            self.cod_minor = patch.cod_minor;
        }
        if patch.appearance.is_some() {
            self.appearance = patch.appearance;
        }
        if patch.container_id.is_some() {
            self.container_id = patch.container_id.clone();
        }
        if patch.can_pair.is_some() {
            self.can_pair = patch.can_pair;
        }
    }
}

/// How the app can try to connect/disconnect a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    /// Bluetooth audio endpoint: KS property one-shot reconnect/disconnect.
    Audio,
    /// BLE GATT device: hold/release GATT services (best effort).
    LeGatt,
    /// No safe manual control is exposed by Windows for this device class
    /// (classic HID/input, phones, controllers without an audio endpoint).
    /// Status is still live; the user manages connections in Windows Settings.
    Unsupported,
}

impl Control {
    pub fn label(self) -> &'static str {
        match self {
            Control::Audio => "Audio endpoint (KS reconnect/disconnect)",
            Control::LeGatt => "BLE GATT session (best effort)",
            Control::Unsupported => "Status only (managed by Windows)",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Control::Audio => {
                "Uses the Windows Bluetooth audio driver (A2DP/HFP), same as the Windows sound tray."
            }
            Control::LeGatt => {
                "Requests a GATT connection. Disconnect releases the hold; Windows may keep the link for HID/BLE profiles."
            }
            Control::Unsupported => {
                "Windows does not expose a safe manual connect/disconnect API for classic HID/input, phone or controller profiles. Use Windows Settings or the device's own button; live status is still shown here."
            }
        }
    }

    /// Whether the app offers manual connect/disconnect actions.
    pub fn actionable(self) -> bool {
        !matches!(self, Control::Unsupported)
    }
}

/// A manual action the user can request for a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Connect,
    Disconnect,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Connect => "Connect",
            Action::Disconnect => "Disconnect",
        }
    }

    pub fn done_label(self) -> &'static str {
        match self {
            Action::Connect => "Connected",
            Action::Disconnect => "Disconnected",
        }
    }
}

/// A device merged from all its AEP observations (classic and/or BLE).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub address: String,
    /// Primary AEP id (classic id when both transports are seen).
    pub aep_id: String,
    pub name: String,
    /// Primary transport: Classic when the device has a classic endpoint.
    pub transport: Transport,
    pub transports: Vec<Transport>,
    pub kind: DeviceKind,
    pub connected: bool,
    pub paired: bool,
    pub present: bool,
    pub signal: Option<i32>,
    pub battery: Option<u8>,
    pub cod: Option<(u16, u16)>,
    pub appearance: Option<u16>,
    pub container_id: Option<String>,
    /// True when a Windows audio endpoint (render or capture) belongs to the
    /// same device container.
    pub has_audio: bool,
}

impl Device {
    pub fn control(&self) -> Control {
        if self.has_audio {
            Control::Audio
        } else if self.transports == [Transport::Le] {
            Control::LeGatt
        } else {
            Control::Unsupported
        }
    }

    /// Sort key: connected first, then audio devices, then name.
    pub fn sort_key(&self) -> (u8, u8, String) {
        (
            if self.connected { 0 } else { 1 },
            if self.kind == DeviceKind::Audio { 0 } else { 1 },
            self.name.to_lowercase(),
        )
    }
}

/// An unpaired device discovered while scanning, with the AEP id used to pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NearbyDevice {
    pub aep_id: String,
    pub name: String,
    pub address: String,
    pub transport: Transport,
    pub kind: DeviceKind,
    pub signal: Option<i32>,
}

/// Compute the effective kind for a set of observations of one device.
fn resolve_kind(raws: &[&RawDevice]) -> DeviceKind {
    // 1. Class of Device (classic)
    for r in raws {
        if let (Some(major), Some(minor)) = (r.cod_major, r.cod_minor) {
            if let Some(kind) = kind_from_cod(major, minor) {
                return kind;
            }
        }
    }
    // 2. BLE appearance
    for r in raws {
        if let Some(a) = r.appearance {
            if let Some(kind) = kind_from_appearance(a) {
                return kind;
            }
        }
    }
    // 3. Name heuristics
    for r in raws {
        if let Some(kind) = kind_from_name(&r.name) {
            return kind;
        }
    }
    DeviceKind::Other
}

/// Resolve the kind of a single raw observation (used for nearby devices).
pub fn kind_from_raw(r: &RawDevice) -> DeviceKind {
    resolve_kind(&[r])
}

/// Merge all AEP observations into the list of user-visible devices.
pub fn merge_devices<'a, I>(raws: I, audio_containers: &BTreeSet<String>) -> Vec<Device>
where
    I: IntoIterator<Item = &'a RawDevice>,
{
    let mut groups: BTreeMap<String, Vec<&RawDevice>> = BTreeMap::new();
    for r in raws {
        if r.aep_id.is_empty() {
            continue;
        }
        let key = if !r.address.is_empty() {
            normalize_address(&r.address)
        } else {
            address_from_aep_id(&r.aep_id).unwrap_or_else(|| r.aep_id.clone())
        };
        groups.entry(key).or_default().push(r);
    }

    let mut devices: Vec<Device> = groups
        .into_iter()
        .map(|(address, mut raws)| {
            // Classic observation first so the primary fields prefer it.
            raws.sort_by_key(|r| if r.transport == Transport::Classic { 0 } else { 1 });
            let primary = raws[0];
            let mut transports: Vec<Transport> = Vec::new();
            for r in &raws {
                if !transports.contains(&r.transport) {
                    transports.push(r.transport);
                }
            }
            transports.sort();
            let name = raws
                .iter()
                .map(|r| r.name.trim())
                .find(|n| !n.is_empty())
                .unwrap_or("Unknown device")
                .to_string();
            let connected = raws.iter().any(|r| r.connected == Some(true));
            let paired = raws.iter().any(|r| r.paired == Some(true));
            let present = raws.iter().any(|r| r.present == Some(true));
            let signal = raws
                .iter()
                .filter_map(|r| r.signal)
                .max_by_key(|s| *s as i64)
                .or_else(|| raws.iter().filter_map(|r| r.signal).next());
            let battery = raws.iter().find_map(|r| r.battery);
            let cod_major = raws.iter().find_map(|r| r.cod_major);
            let cod_minor = raws.iter().find_map(|r| r.cod_minor);
            let cod = cod_major.map(|m| (m, cod_minor.unwrap_or(0)));
            let appearance = raws.iter().find_map(|r| r.appearance);
            let container_id = raws
                .iter()
                .find_map(|r| r.container_id.clone())
                .map(|c| c.trim_matches(['{', '}']).to_uppercase());
            let has_audio = container_id
                .as_ref()
                .map(|c| audio_containers.contains(c))
                .unwrap_or(false);
            let kind = resolve_kind(&raws);
            Device {
                address,
                aep_id: primary.aep_id.clone(),
                name,
                transport: primary.transport,
                transports,
                kind,
                connected,
                paired,
                present,
                signal,
                battery,
                cod,
                appearance,
                container_id,
                has_audio,
            }
        })
        .collect();

    devices.sort_by_key(|d| d.sort_key());
    devices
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
    fn cod_matches_devices_on_this_pc() {
        assert_eq!(kind_from_cod(4, 1), Some(DeviceKind::Audio)); // NIRVANAA 751ANC
        assert_eq!(kind_from_cod(5, 2), Some(DeviceKind::Gamepad)); // Pro Controller
        assert_eq!(kind_from_cod(2, 3), Some(DeviceKind::Phone)); // Ajinkya's S24 Ultra
        assert_eq!(kind_from_cod(0, 0), None); // LE-WH-CH720N reports 0/0
        assert_eq!(kind_from_cod(5, 1), Some(DeviceKind::Gamepad)); // joystick
        assert_eq!(kind_from_cod(5, 3), Some(DeviceKind::Remote));
        assert_eq!(kind_from_cod(5, 0x10), Some(DeviceKind::Input));
        assert_eq!(kind_from_cod(1, 0), Some(DeviceKind::Computer));
        assert_eq!(kind_from_cod(7, 0), Some(DeviceKind::Wearable));
        assert_eq!(kind_from_cod(42, 0), Some(DeviceKind::Other));
    }

    #[test]
    fn appearance_decoding() {
        assert_eq!(kind_from_appearance(0), None);
        assert_eq!(kind_from_appearance(1), Some(DeviceKind::Phone));
        // Full 16-bit encoding: HID category (15) << 6 | gamepad (4)
        assert_eq!(kind_from_appearance((15 << 6) | 4), Some(DeviceKind::Gamepad));
        assert_eq!(kind_from_appearance((15 << 6) | 1), Some(DeviceKind::Input));
        assert_eq!(kind_from_appearance(15), Some(DeviceKind::Input));
        assert_eq!(kind_from_appearance(10), Some(DeviceKind::Audio));
        assert_eq!(kind_from_appearance(3), Some(DeviceKind::Wearable));
    }

    #[test]
    fn name_heuristics_cover_this_pcs_devices() {
        assert_eq!(kind_from_name("LE-WH-CH720N"), Some(DeviceKind::Audio));
        assert_eq!(kind_from_name("Sony WH-1000XM5"), Some(DeviceKind::Audio));
        assert_eq!(kind_from_name("GamePadPlus V3"), Some(DeviceKind::Gamepad));
        assert_eq!(kind_from_name("Pro Controller"), Some(DeviceKind::Gamepad));
        assert_eq!(kind_from_name("Toad Ergo 4"), Some(DeviceKind::Input));
        assert_eq!(kind_from_name("Ajinkya's S24 Ultra"), Some(DeviceKind::Phone));
        assert_eq!(kind_from_name("JBL Flip 6"), None);
    }

    #[test]
    fn address_helpers() {
        assert_eq!(normalize_address("74:F6:7A:FC:81:AF"), "74:f6:7a:fc:81:af");
        assert_eq!(normalize_address("74f67afc81af"), "74:f6:7a:fc:81:af");
        assert_eq!(normalize_address("garbage"), "garbage");
        assert_eq!(address_to_u64("74:f6:7a:fc:81:af"), Some(0x74f67afc81af));
        assert_eq!(address_to_u64("nope"), None);
        assert_eq!(
            address_from_aep_id("Bluetooth#Bluetoothd0:39:57:dc:7d:8c-03:00:94:03:1b:da"),
            Some("03:00:94:03:1b:da".into())
        );
        assert_eq!(
            address_from_aep_id("BluetoothLE#BluetoothLEd0:39:57:dc:7d:8c-c1:26:3a:61:14:4d"),
            Some("c1:26:3a:61:14:4d".into())
        );
        assert_eq!(address_from_aep_id("no-address-here"), None);
        assert_eq!(
            Transport::from_aep_id("BluetoothLE#BluetoothLEd0:39:57:dc:7d:8c-c1:26:3a:61:14:4d"),
            Transport::Le
        );
        assert_eq!(
            Transport::from_aep_id("Bluetooth#Bluetoothd0:39:57:dc:7d:8c-88:92:cc:d0:f3:81"),
            Transport::Classic
        );
    }

    #[test]
    fn patch_only_touches_present_fields() {
        let mut d = raw("a", Transport::Classic, "Sony", "88:92:cc:d0:f3:81");
        d.connected = Some(false);
        d.signal = Some(-50);
        let patch = RawDevice {
            aep_id: "a".into(),
            connected: Some(true),
            ..Default::default()
        };
        d.apply_patch(&patch);
        assert_eq!(d.connected, Some(true));
        assert_eq!(d.name, "Sony");
        assert_eq!(d.signal, Some(-50));
        assert_eq!(d.paired, Some(true));
    }

    #[test]
    fn merge_keeps_single_classic_device() {
        let mut d = raw("Bluetooth#x-88:92:cc:d0:f3:81", Transport::Classic, "LE-WH-CH720N", "88:92:cc:d0:f3:81");
        d.connected = Some(false);
        d.cod_major = Some(0);
        d.cod_minor = Some(0);
        d.container_id = Some("fa656a10-7f0d-5a6a-8dbb-6bd677122556".into());
        let mut audio = BTreeSet::new();
        audio.insert("FA656A10-7F0D-5A6A-8DBB-6BD677122556".to_string());
        let out = merge_devices(std::iter::once(&d), &audio);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, DeviceKind::Audio); // falls back to name heuristic
        assert_eq!(out[0].control(), Control::Audio);
        assert!(out[0].has_audio);
        assert!(!out[0].connected);
    }

    #[test]
    fn merge_combines_classic_and_le_observations() {
        let mut c = raw("Bluetooth#a-74:f6:7a:fc:81:af", Transport::Classic, "Ajinkya's S24 Ultra", "74:f6:7a:fc:81:af");
        c.connected = Some(false);
        c.cod_major = Some(2);
        c.cod_minor = Some(3);
        let mut le = raw("BluetoothLE#a-74:f6:7a:fc:81:af", Transport::Le, "Ajinkya's S24 Ultra", "74:F6:7A:FC:81:AF");
        le.connected = Some(true);
        let out = merge_devices([&c, &le].into_iter(), &BTreeSet::new());
        assert_eq!(out.len(), 1);
        let d = &out[0];
        assert_eq!(d.transport, Transport::Classic);
        assert_eq!(d.transports, vec![Transport::Classic, Transport::Le]);
        assert!(d.connected, "connected on either transport counts");
        assert_eq!(d.address, "74:f6:7a:fc:81:af");
        assert_eq!(d.kind, DeviceKind::Phone);
        assert_eq!(d.control(), Control::Unsupported);
    }

    #[test]
    fn merge_groups_by_address_and_sorts() {
        let mut a = raw("Bluetooth#a-82:90:23:23:ed:e3", Transport::Classic, "Pro Controller", "82:90:23:23:ed:e3");
        a.connected = Some(true);
        a.cod_major = Some(5);
        a.cod_minor = Some(2);
        let b = raw("BluetoothLE#b-03:90:23:23:ed:e3", Transport::Le, "GamePadPlus V3", "03:90:23:23:ed:e3");
        let mut c = raw("BluetoothLE#c-c1:26:3a:61:14:4d", Transport::Le, "Toad Ergo 4", "c1:26:3a:61:14:4d");
        c.battery = Some(100);
        let out = merge_devices([&b, &c, &a].into_iter(), &BTreeSet::new());
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].name, "Pro Controller"); // connected first
        assert_eq!(out[0].control(), Control::Unsupported);
        assert!(!out[0].control().actionable());
        assert_eq!(out[1].name, "GamePadPlus V3");
        assert_eq!(out[1].control(), Control::LeGatt);
        assert_eq!(out[2].battery, Some(100));
        assert_eq!(out[2].kind, DeviceKind::Input); // name heuristic "ergo"
    }

    #[test]
    fn merge_without_address_falls_back_to_aep_id() {
        let mut d = raw("Bluetooth#NoAddr", Transport::Classic, "Mystery", "");
        d.cod_major = Some(9);
        d.cod_minor = Some(0);
        let out = merge_devices(std::iter::once(&d), &BTreeSet::new());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "Bluetooth#NoAddr");
        assert_eq!(out[0].kind, DeviceKind::Health);
    }
}
