//! WinRT helpers: parse AEP properties, create device watchers, pair/unpair,
//! and hold BLE GATT connections.

use super::{Event, Sink};
use crate::model::*;
use std::collections::HashMap;
use windows::core::{GUID, HSTRING, IInspectable, Interface};
use windows::Devices::Bluetooth::{
    BluetoothConnectionStatus, BluetoothLEDevice, GenericAttributeProfile::{GattCommunicationStatus, GattDeviceService},
};
use windows::Devices::Enumeration::*;
use windows::Foundation::*;
use windows_collections::{IIterable, IVectorView};

/// Properties requested for every paired AEP observation.
pub const PROPS: [&str; 11] = [
    "System.Devices.Aep.IsConnected",
    "System.Devices.Aep.IsPaired",
    "System.Devices.Aep.DeviceAddress",
    "System.Devices.Aep.ContainerId",
    "System.Devices.Aep.SignalStrength",
    "System.Devices.Aep.Bluetooth.Cod.Major",
    "System.Devices.Aep.Bluetooth.Cod.Minor",
    "System.Devices.Aep.Bluetooth.Le.Appearance.Category",
    "System.Devices.Aep.CanPair",
    "System.Devices.Aep.IsPresent",
    BATTERY_PROPERTY_KEY,
];

pub fn err_str(e: windows::core::Error) -> String {
    format!("{e}")
}

fn as_bool(v: &windows::core::IInspectable) -> Option<bool> {
    v.cast::<IReference<bool>>().ok()?.Value().ok()
}

fn as_string(v: &windows::core::IInspectable) -> Option<String> {
    Some(v.cast::<IReference<HSTRING>>().ok()?.Value().ok()?.to_string())
}

fn as_i32(v: &windows::core::IInspectable) -> Option<i32> {
    v.cast::<IReference<i32>>().ok()?.Value().ok()
}

fn as_u16(v: &windows::core::IInspectable) -> Option<u16> {
    v.cast::<IReference<u16>>()
        .ok()
        .and_then(|r| r.Value().ok())
        .or_else(|| {
            v.cast::<IReference<u32>>()
                .ok()
                .and_then(|r| r.Value().ok())
                .and_then(|n| u16::try_from(n).ok())
        })
        .or_else(|| as_i32(v).and_then(|n| u16::try_from(n).ok()))
}

fn as_u8(v: &windows::core::IInspectable) -> Option<u8> {
    v.cast::<IReference<u8>>()
        .ok()
        .and_then(|r| r.Value().ok())
        .or_else(|| {
            v.cast::<IReference<u32>>()
                .ok()
                .and_then(|r| r.Value().ok())
                .and_then(|n| u8::try_from(n).ok())
        })
        .or_else(|| as_i32(v).and_then(|n| u8::try_from(n).ok()))
}

/// Format a GUID as uppercase `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (no braces).
pub fn guid_string(g: &GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4],
        g.data4[5], g.data4[6], g.data4[7]
    )
}

fn as_guid_string(v: &windows::core::IInspectable) -> Option<String> {
    let g = v.cast::<IReference<GUID>>().ok()?.Value().ok()?;
    Some(guid_string(&g))
}

/// Fold one AEP property into a raw device record. Unknown keys are ignored.
fn apply_property(raw: &mut RawDevice, key: &str, value: &windows::core::IInspectable) {
    match key {
        "System.Devices.Aep.IsConnected" => raw.connected = as_bool(value),
        "System.Devices.Aep.IsPaired" => raw.paired = as_bool(value),
        "System.Devices.Aep.DeviceAddress" => {
            if let Some(a) = as_string(value) {
                if !a.is_empty() {
                    raw.address = normalize_address(&a);
                }
            }
        }
        "System.Devices.Aep.ContainerId" => raw.container_id = as_guid_string(value),
        "System.Devices.Aep.SignalStrength" => raw.signal = as_i32(value),
        "System.Devices.Aep.Bluetooth.Cod.Major" => raw.cod_major = as_u16(value),
        "System.Devices.Aep.Bluetooth.Cod.Minor" => raw.cod_minor = as_u16(value),
        "System.Devices.Aep.Bluetooth.Le.Appearance.Category" => {
            raw.appearance = as_u16(value).filter(|a| *a != 0)
        }
        "System.Devices.Aep.CanPair" => raw.can_pair = as_bool(value),
        "System.Devices.Aep.IsPresent" => raw.present = as_bool(value),
        BATTERY_PROPERTY_KEY => {
            raw.battery = as_u8(value).filter(|b| *b <= 100);
        }
        _ => {}
    }
}

fn parse_map(raw: &mut RawDevice, map: &i_unknown_map::Map) {
    for kv in map {
        let key = kv.Key().map(|k| k.to_string()).unwrap_or_default();
        if let Ok(v) = kv.Value() {
            apply_property(raw, &key, &v);
        }
    }
}

// Small helper module to keep the map type readable.
mod i_unknown_map {
    use windows::core::{IInspectable, HSTRING};
    pub type Map = windows_collections::IMapView<HSTRING, IInspectable>;
}

/// Build a full raw observation from an `Added` event.
pub fn raw_from_information(info: &DeviceInformation, transport: Transport) -> RawDevice {
    let mut raw = RawDevice {
        aep_id: info.Id().map(|h| h.to_string()).unwrap_or_default(),
        transport,
        name: info.Name().map(|h| h.to_string()).unwrap_or_default(),
        paired: Some(true),
        ..Default::default()
    };
    if let Ok(props) = info.Properties() {
        parse_map(&mut raw, &props);
    }
    finalize(&mut raw);
    raw
}

/// Build a patch from an `Updated` event (only reported fields are set).
pub fn patch_from_update(update: &DeviceInformationUpdate, transport: Transport) -> RawDevice {
    let mut raw = RawDevice {
        aep_id: update.Id().map(|h| h.to_string()).unwrap_or_default(),
        transport,
        ..Default::default()
    };
    if let Ok(props) = update.Properties() {
        parse_map(&mut raw, &props);
    }
    if raw.address.is_empty() {
        raw.address = address_from_aep_id(&raw.aep_id).unwrap_or_default();
    }
    raw
}

fn finalize(raw: &mut RawDevice) {
    if raw.aep_id.is_empty() {
        return;
    }
    raw.transport = Transport::from_aep_id(&raw.aep_id);
    if raw.address.is_empty() {
        raw.address = address_from_aep_id(&raw.aep_id).unwrap_or_default();
    }
    if raw.container_id.is_none() {
        // Nothing to do; container id stays None until reported.
    }
}

/// Create a watcher for paired AEPs of the given transport.
pub fn create_paired_watcher(transport: Transport) -> windows::core::Result<DeviceWatcher> {
    let filter = format!(
        "(System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True AND System.Devices.Aep.ProtocolId:=\"{{{}}}\")",
        transport.protocol_id()
    );
    let props: IIterable<HSTRING> = PROPS.iter().map(|s| HSTRING::from(*s)).collect::<Vec<_>>().into();
    DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(filter),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )
}

/// Create a watcher for unpaired AEPs of the given transport (nearby scan).
pub fn create_unpaired_watcher(transport: Transport) -> windows::core::Result<DeviceWatcher> {
    let filter = format!(
        "(System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False AND System.Devices.Aep.ProtocolId:=\"{{{}}}\")",
        transport.protocol_id()
    );
    let props: IIterable<HSTRING> = PROPS.iter().map(|s| HSTRING::from(*s)).collect::<Vec<_>>().into();
    DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(filter),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )
}

/// Register the standard handlers of a paired watcher and start it.
pub fn register_paired_watcher(watcher: &DeviceWatcher, transport: Transport, sink: Sink) {
    let s = sink.clone();
    let _ = watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_w, d| {
        if let Some(d) = d.as_ref() {
            let raw = raw_from_information(d, transport);
            if !raw.aep_id.is_empty() {
                log::debug!("added {} {} connected={:?}", raw.transport.label(), raw.name, raw.connected);
                s.emit(Event::Upsert(raw));
            }
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_w, u| {
        if let Some(u) = u.as_ref() {
            let patch = patch_from_update(u, transport);
            if !patch.aep_id.is_empty() {
                s.emit(Event::Patch(patch));
            }
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_w, u| {
        if let Some(u) = u.as_ref() {
            if let Ok(id) = u.Id() {
                s.emit(Event::Removed(id.to_string()));
            }
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_w, _o| {
        log::info!("{} watcher enumeration complete", transport.label());
        s.emit(Event::EnumerationDone(transport));
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.Stopped(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_w, _o| {
        log::warn!("{} watcher stopped", transport.label());
        s.emit(Event::WatcherStopped(transport));
        Ok(())
    }));
}

/// Register handlers for an unpaired (nearby) watcher and start it.
pub fn register_unpaired_watcher(watcher: &DeviceWatcher, transport: Transport, sink: Sink) {
    let s = sink.clone();
    let _ = watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_w, d| {
        if let Some(d) = d.as_ref() {
            let raw = raw_from_information(d, transport);
            if raw.aep_id.is_empty() || raw.name.trim().is_empty() {
                return Ok(());
            }
            if raw.paired == Some(true) {
                return Ok(());
            }
            let nearby = NearbyDevice {
                aep_id: raw.aep_id.clone(),
                name: raw.name.clone(),
                address: raw.address.clone(),
                transport,
                kind: kind_from_raw(&raw),
                signal: raw.signal,
            };
            s.emit(Event::NearbyUpsert(nearby));
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_w, u| {
        if let Some(u) = u.as_ref() {
            let patch = patch_from_update(u, transport);
            if let Some(true) = patch.paired {
                if !patch.aep_id.is_empty() {
                    s.emit(Event::NearbyRemoved(patch.aep_id));
                }
            }
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_w, u| {
        if let Some(u) = u.as_ref() {
            if let Ok(id) = u.Id() {
                s.emit(Event::NearbyRemoved(id.to_string()));
            }
        }
        Ok(())
    }));
    let s = sink.clone();
    let _ = watcher.EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_w, _o| {
        log::info!("nearby {} watcher enumeration complete", transport.label());
        s.emit(Event::Note(format!("Nearby scan ({}): initial scan complete", transport.label())));
        Ok(())
    }));
}

/// Pair a nearby device by AEP id. Uses WinRT custom pairing with a handler
/// that accepts ConfirmOnly / ConfirmPinMatch ceremonies (Just Works) and
/// answers ProvidePin requests with 0000. `DeviceInformationPairing::PairAsync`
/// without a ceremony handler fails with `Failed` for BLE HID devices.
pub fn pair_device(aep_id: &str) -> Result<String, String> {
    let props: IIterable<HSTRING> = vec![HSTRING::from("System.Devices.Aep.IsPaired")].into();
    let op = DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
        &HSTRING::from(aep_id),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )
    .map_err(err_str)?;
    let info = op.get().map_err(err_str)?;
    let pairing = info.Pairing().map_err(err_str)?;
    let custom = pairing.Custom().map_err(err_str)?;
    let _token = custom
        .PairingRequested(&TypedEventHandler::<
            DeviceInformationCustomPairing,
            DevicePairingRequestedEventArgs,
        >::new(move |_sender, args| {
            if let Some(a) = args.as_ref() {
                let kind = a
                    .PairingKind()
                    .unwrap_or(DevicePairingKinds::ConfirmOnly);
                log::info!("pairing requested: kind={kind:?}");
                eprintln!("[pair] pairing requested: kind={kind:?}");
                match kind {
                    DevicePairingKinds::ProvidePin | DevicePairingKinds::DisplayPin => {
                        // No display is available from the app side; try the
                        // common default HID PIN.
                        let _ = a.AcceptWithPin(&HSTRING::from("0000"));
                    }
                    _ => {
                        let _ = a.Accept();
                    }
                }
            }
            Ok(())
        }))
        .map_err(err_str)?;
    let kinds = DevicePairingKinds::ConfirmOnly
        | DevicePairingKinds::ProvidePin
        | DevicePairingKinds::ConfirmPinMatch;
    let result = custom
        .PairWithProtectionLevelAsync(kinds, DevicePairingProtectionLevel::Default)
        .map_err(err_str)?
        .get()
        .map_err(err_str)?;
    let status = result.Status().map_err(err_str)?;
    if status == DevicePairingResultStatus::Paired {
        Ok("Paired".to_string())
    } else {
        Err(format!("Pairing failed: {status:?}"))
    }
}

/// Remove the pairing of a paired device by AEP id.
pub fn unpair_device(aep_id: &str) -> Result<String, String> {
    let props: IIterable<HSTRING> = vec![HSTRING::from("System.Devices.Aep.IsPaired")].into();
    let op = DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
        &HSTRING::from(aep_id),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )
    .map_err(err_str)?;
    let info = op.get().map_err(err_str)?;
    let pairing = info.Pairing().map_err(err_str)?;
    let result = pairing.UnpairAsync().map_err(err_str)?.get().map_err(err_str)?;
    let status = result.Status().map_err(err_str)?;
    if status == DeviceUnpairingResultStatus::Unpaired {
        Ok("Unpaired".to_string())
    } else {
        Err(format!("Unpair failed: {status:?}"))
    }
}

/// Active GATT holds for BLE devices.
pub struct GattHold {
    _device: BluetoothLEDevice,
    _services: IVectorView<GattDeviceService>,
}

/// Request a GATT connection for a BLE device and keep the services alive.
/// Windows performs the actual ATT connection when the first GATT service is
/// requested (uncached). This is best-effort: the remote device must be
/// powered and in range.
pub fn gatt_connect(address: &str, holds: &mut HashMap<u64, GattHold>) -> Result<String, String> {
    let addr = address_to_u64(address).ok_or_else(|| "invalid Bluetooth address".to_string())?;
    let op = BluetoothLEDevice::FromBluetoothAddressAsync(addr).map_err(err_str)?;
    let device = op.get().map_err(err_str)?;
    let result = device.GetGattServicesAsync().map_err(err_str)?.get().map_err(err_str)?;
    let status = result.Status().map_err(err_str)?;
    if status == GattCommunicationStatus::Success {
        let services = result.Services().map_err(err_str)?;
        let count = services.Size().unwrap_or(0);
        // Windows can answer GetGattServicesAsync from its GATT cache even when
        // the device is not advertising / not reachable. Confirm the link is
        // actually up before claiming success (give it a moment to come up).
        let mut conn = device
            .ConnectionStatus()
            .unwrap_or(BluetoothConnectionStatus::Disconnected);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while conn != BluetoothConnectionStatus::Connected
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(150));
            conn = device
                .ConnectionStatus()
                .unwrap_or(BluetoothConnectionStatus::Disconnected);
        }
        if conn != BluetoothConnectionStatus::Connected {
            return Err(
                "Device did not connect — it is not advertising on Bluetooth LE right now \
                 (check that it is powered on, in Bluetooth mode and in range). Windows returned \
                 cached GATT services, but no live connection was established."
                    .to_string(),
            );
        }
        holds.insert(
            addr,
            GattHold {
                _device: device,
                _services: services,
            },
        );
        Ok(format!("GATT connected ({count} services)"))
    } else {
        Err(format!("GATT connection failed: {status:?}"))
    }
}

/// Release the GATT hold for a BLE device. Windows may keep the link if a
/// profile (HID, etc.) still uses it.
pub fn gatt_disconnect(address: &str, holds: &mut HashMap<u64, GattHold>) -> Result<String, String> {
    let addr = address_to_u64(address).ok_or_else(|| "invalid Bluetooth address".to_string())?;
    if holds.remove(&addr).is_some() {
        Ok("Released GATT services (Windows may keep the link for other profiles)".to_string())
    } else {
        Err("No GATT session held by this app for this device".to_string())
    }
}

#[allow(dead_code)]
fn _unused(_: BluetoothConnectionStatus) {}
