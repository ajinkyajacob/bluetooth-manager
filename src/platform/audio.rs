//! Bluetooth audio connect/disconnect via the Windows Core Audio topology and
//! the `KSPROPSETID_BtAudio` one-shot reconnect/disconnect property.
//!
//! Approach (same as ToothTray and other tray utilities):
//! 1. Enumerate render + capture audio endpoints (`IMMDeviceEnumerator`).
//! 2. Group endpoints by `PKEY_Device_ContainerId`, which matches the AEP
//!    `System.Devices.Aep.ContainerId` of the paired Bluetooth device.
//! 3. From each endpoint's device topology, walk to the connected Bluetooth
//!    side (`\\?\bth...`) and activate `IKsControl` on it.
//! 4. Send `KSPROPERTY_ONESHOT_RECONNECT` or `KSPROPERTY_ONESHOT_DISCONNECT`
//!    with the `KSPROPSETID_BtAudio` property set.

use std::collections::BTreeSet;
use windows::core::{GUID, Interface, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eCapture, eRender, IConnector, IDeviceTopology, IMMDevice, IMMDeviceEnumerator, IPart,
    DEVICE_STATE, DEVICE_STATEMASK_ALL, MMDeviceEnumerator,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSIDENTIFIER, KSIDENTIFIER_0_0,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

const KSPROPSETID_BT_AUDIO: GUID = GUID::from_u128(0x7FA06C40_B8F6_4C7E_8556_E8C33A12E54D);
const KSPROPERTY_ONESHOT_RECONNECT: u32 = 0;
const KSPROPERTY_ONESHOT_DISCONNECT: u32 = 1;
const KSPROPERTY_TYPE_GET: u32 = 0x0000_0001;

const PKEY_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0),
    pid: 14,
};
const PKEY_CONTAINER_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x8C7ED206_3F8A_4827_B3AB_AE9E1FAEFC6C),
    pid: 2,
};

fn e2s(e: windows::core::Error) -> String {
    format!("{e}")
}

fn normalize_container(id: &str) -> String {
    id.trim_matches(['{', '}']).to_uppercase()
}

fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

unsafe fn open_enumerator() -> Result<IMMDeviceEnumerator, String> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(e2s)
}

unsafe fn prop_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let pv = store.GetValue(key).ok()?;
    let p = PropVariantToStringAlloc(&pv).ok()?;
    let s = p.to_string().ok()?;
    CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
    Some(s)
}

/// All device containers that own at least one render or capture audio
/// endpoint (regardless of whether the endpoint is currently active).
pub fn audio_containers() -> Result<BTreeSet<String>, String> {
    ensure_com();
    unsafe {
        let enumerator = open_enumerator()?;
        let mut set = BTreeSet::new();
        for flow in [eRender, eCapture] {
            let collection = enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL))
                .map_err(e2s)?;
            let count = collection.GetCount().map_err(e2s)?;
            for i in 0..count {
                let Ok(device) = collection.Item(i) else {
                    continue;
                };
                let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
                    continue;
                };
                if let Some(cid) = prop_string(&store, &PKEY_CONTAINER_ID) {
                    set.insert(normalize_container(&cid));
                }
            }
        }
        Ok(set)
    }
}

/// Walk from an audio endpoint to the connected Bluetooth KS filter devices
/// and activate `IKsControl` on each.
unsafe fn bluetooth_ks_controls(
    enumerator: &IMMDeviceEnumerator,
    endpoint: &IMMDevice,
) -> Vec<IKsControl> {
    let mut out = Vec::new();
    let Ok(topology) = endpoint.Activate::<IDeviceTopology>(CLSCTX_ALL, None) else {
        return out;
    };
    let count = topology.GetConnectorCount().unwrap_or(0);
    for i in 0..count {
        let Ok(connector) = topology.GetConnector(i) else {
            continue;
        };
        let Ok(other) = connector.GetConnectedTo() else {
            continue;
        };
        let Ok(part) = other.cast::<IPart>() else {
            continue;
        };
        let Ok(other_topology) = part.GetTopologyObject() else {
            continue;
        };
        let Ok(device_id) = other_topology.GetDeviceId() else {
            continue;
        };
        let id = device_id.to_string().unwrap_or_default();
        if !id.to_lowercase().contains(r"\\?\bth") {
            continue;
        }
        let Ok(other_dev) = enumerator.GetDevice(PCWSTR(device_id.0)) else {
            continue;
        };
        if let Ok(ks) = other_dev.Activate::<IKsControl>(CLSCTX_ALL, None) {
            out.push(ks);
        }
    }
    out
}

/// Send a one-shot reconnect (`reconnect = true`) or disconnect
/// (`reconnect = false`) to every Bluetooth audio endpoint of the device
/// container. Returns the number of KS property requests that succeeded.
pub fn send_oneshot(container_id: &str, reconnect: bool) -> Result<usize, String> {
    ensure_com();
    let target = normalize_container(container_id);
    unsafe {
        let enumerator = open_enumerator()?;
        let mut sent = 0usize;
        let mut last_error: Option<String> = None;
        let mut matching_endpoints = 0usize;

        for flow in [eRender, eCapture] {
            let collection = enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL))
                .map_err(e2s)?;
            let count = collection.GetCount().map_err(e2s)?;
            for i in 0..count {
                let Ok(endpoint) = collection.Item(i) else {
                    continue;
                };
                let Ok(store) = endpoint.OpenPropertyStore(STGM_READ) else {
                    continue;
                };
                let Some(cid) = prop_string(&store, &PKEY_CONTAINER_ID) else {
                    continue;
                };
                if normalize_container(&cid) != target {
                    continue;
                }
                matching_endpoints += 1;
                let controls = bluetooth_ks_controls(&enumerator, &endpoint);
                if controls.is_empty() {
                    last_error = Some("Audio endpoint has no connected Bluetooth KS filter".into());
                }
                for ks in controls {
                    let mut prop = KSIDENTIFIER::default();
                    prop.Anonymous.Anonymous = KSIDENTIFIER_0_0 {
                        Set: KSPROPSETID_BT_AUDIO,
                        Id: if reconnect {
                            KSPROPERTY_ONESHOT_RECONNECT
                        } else {
                            KSPROPERTY_ONESHOT_DISCONNECT
                        },
                        Flags: KSPROPERTY_TYPE_GET,
                    };
                    let mut returned = 0u32;
                    match ks.KsProperty(
                        &prop,
                        std::mem::size_of::<KSIDENTIFIER>() as u32,
                        std::ptr::null_mut(),
                        0,
                        &mut returned,
                    ) {
                        Ok(()) => sent += 1,
                        Err(e) => last_error = Some(format!("KsProperty failed: {e}")),
                    }
                }
            }
        }

        if sent == 0 {
            let reason = match last_error {
                Some(e) => e,
                None if matching_endpoints == 0 => {
                    "No audio endpoint registered for this device (it may only support non-audio profiles)"
                        .to_string()
                }
                None => "Bluetooth audio driver did not accept the request".to_string(),
            };
            return Err(reason);
        }
        let _ = PKEY_FRIENDLY_NAME;
        Ok(sent)
    }
}

/// Helper for diagnostics: list render/capture endpoints of a container.
pub fn endpoint_names(container_id: &str) -> Vec<String> {
    ensure_com();
    let target = normalize_container(container_id);
    let mut out = Vec::new();
    unsafe {
        let Ok(enumerator) = open_enumerator() else {
            return out;
        };
        for flow in [eRender, eCapture] {
            let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL)) else {
                continue;
            };
            let Ok(count) = collection.GetCount() else {
                continue;
            };
            for i in 0..count {
                let Ok(endpoint) = collection.Item(i) else {
                    continue;
                };
                let Ok(store) = endpoint.OpenPropertyStore(STGM_READ) else {
                    continue;
                };
                let Some(cid) = prop_string(&store, &PKEY_CONTAINER_ID) else {
                    continue;
                };
                if normalize_container(&cid) == target {
                    let name = prop_string(&store, &PKEY_FRIENDLY_NAME).unwrap_or_default();
                    out.push(name);
                }
            }
        }
    }
    out
}

#[allow(dead_code)]
fn _unused(_: IConnector) {}


/// Diagnostic: dump the audio topology chain of every endpoint of a container.
pub fn debug_container(container_id: &str) -> Vec<String> {
    ensure_com();
    let target = normalize_container(container_id);
    let mut out = Vec::new();
    unsafe {
        let Ok(enumerator) = open_enumerator() else {
            out.push("no enumerator".into());
            return out;
        };
        for flow in [eRender, eCapture] {
            let Ok(collection) =
                enumerator.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL))
            else {
                continue;
            };
            let Ok(count) = collection.GetCount() else {
                continue;
            };
            for i in 0..count {
                let Ok(endpoint) = collection.Item(i) else {
                    continue;
                };
                let Ok(store) = endpoint.OpenPropertyStore(STGM_READ) else {
                    continue;
                };
                let Some(cid) = prop_string(&store, &PKEY_CONTAINER_ID) else {
                    continue;
                };
                if normalize_container(&cid) != target {
                    continue;
                }
                let name = prop_string(&store, &PKEY_FRIENDLY_NAME).unwrap_or_default();
                let state = endpoint.GetState().map(|s| s.0).unwrap_or(0);
                let devid = endpoint
                    .GetId()
                    .map(|p| p.to_string().unwrap_or_default())
                    .unwrap_or_default();
                out.push(format!("endpoint {name:?} state=0x{state:x} id={devid}"));
                match endpoint.Activate::<IDeviceTopology>(CLSCTX_ALL, None) {
                    Err(e) => out.push(format!("  topology error: {e}")),
                    Ok(topology) => {
                        let cc = topology.GetConnectorCount().unwrap_or(0);
                        for j in 0..cc {
                            match topology.GetConnector(j) {
                                Err(e) => out.push(format!("  connector[{j}] error: {e}")),
                                Ok(conn) => match conn.GetConnectedTo() {
                                    Err(e) => out.push(format!("  connector[{j}] GetConnectedTo error: {e}")),
                                    Ok(other) => match other.cast::<IPart>() {
                                        Err(e) => out.push(format!("  connector[{j}] cast IPart error: {e}")),
                                        Ok(part) => {
                                            let dev = part
                                                .GetTopologyObject()
                                                .and_then(|t| t.GetDeviceId());
                                            out.push(format!(
                                                "  connector[{j}] -> other device id: {:?}",
                                                dev.map(|p| p.to_string())
                                            ));
                                        }
                                    },
                                },
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]

mod tests {
    use super::*;

    #[test]
    fn container_normalization() {
        assert_eq!(
            normalize_container("{fa656a10-7f0d-5a6a-8dbb-6bd677122556}"),
            "FA656A10-7F0D-5A6A-8DBB-6BD677122556"
        );
        assert_eq!(
            normalize_container("fa656a10-7f0d-5a6a-8dbb-6bd677122556"),
            "FA656A10-7F0D-5A6A-8DBB-6BD677122556"
        );
    }

    #[test]
    fn bt_audio_property_set_guid_matches_ksmedia() {
        assert_eq!(
            crate::platform::winrt::guid_string(&KSPROPSETID_BT_AUDIO),
            "7FA06C40-B8F6-4C7E-8556-E8C33A12E54D"
        );
    }

    #[test]
    fn enumerate_audio_containers_does_not_fail() {
        // Runs on real Windows: audio service is always available.
        let set = audio_containers();
        assert!(set.is_ok(), "audio_containers failed: {set:?}");
    }
}
