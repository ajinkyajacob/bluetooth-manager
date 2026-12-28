//! Win32 Bluetooth API helpers (`bluetoothapis`) used for diagnostics only.
//!
//! Note: we deliberately do NOT expose service-state toggling
//! (`BluetoothSetServiceState`) as a connect/disconnect mechanism. Testing on
//! Windows 11 showed that disabling a classic device's only profile service
//! (e.g. HID on a controller) makes Windows drop the device's association
//! endpoint / pairing UI entry, and re-enabling it does not restore that
//! state without the device being paired again. Classic HID/phone/controller
//! devices are therefore reported as "status only" in the app.

use crate::model::address_to_u64;
use windows::core::GUID;
use windows::Win32::Devices::Bluetooth::{
    BluetoothEnumerateInstalledServices, BluetoothGetDeviceInfo, BLUETOOTH_ADDRESS,
    BLUETOOTH_ADDRESS_0, BLUETOOTH_DEVICE_INFO,
};

const ERROR_SUCCESS: u32 = 0;

fn device_info(address: &str) -> Result<BLUETOOTH_DEVICE_INFO, String> {
    let addr = address_to_u64(address).ok_or_else(|| "Invalid Bluetooth address".to_string())?;
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        Address: BLUETOOTH_ADDRESS {
            Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: addr },
        },
        ..Default::default()
    };
    let rc = unsafe { BluetoothGetDeviceInfo(None, &mut info) };
    if rc == ERROR_SUCCESS {
        Ok(info)
    } else {
        Err(format!("BluetoothGetDeviceInfo failed (error {rc})"))
    }
}

fn installed_services(info: &BLUETOOTH_DEVICE_INFO) -> Vec<GUID> {
    unsafe {
        let mut count: u32 = 0;
        let rc = BluetoothEnumerateInstalledServices(None, info, &mut count, None);
        // ERROR_MORE_DATA (234) is the expected answer when the buffer is
        // queried with a zero count; it fills `count`.
        if count == 0 || (rc != ERROR_SUCCESS && rc != 234) {
            return Vec::new();
        }
        let mut guids = vec![GUID::default(); count as usize];
        let mut count2 = count;
        let rc2 =
            BluetoothEnumerateInstalledServices(None, info, &mut count2, Some(guids.as_mut_ptr()));
        if rc2 != ERROR_SUCCESS {
            return Vec::new();
        }
        guids.truncate(count2 as usize);
        guids
    }
}

/// Diagnostic helper for the CLI: return the Win32 device record summary.
pub fn describe(address: &str) -> Result<String, String> {
    let info = device_info(address)?;
    let services = installed_services(&info);
    let name = String::from_utf16_lossy(
        &info.szName[..info.szName.iter().position(|c| *c == 0).unwrap_or(248)],
    );
    Ok(format!(
        "name={name:?} connected={} remembered={} authenticated={} cod=0x{:06x} services={services:?}",
        info.fConnected.as_bool(),
        info.fRemembered.as_bool(),
        info.fAuthenticated.as_bool(),
        info.ulClassofDevice,
    ))
}
