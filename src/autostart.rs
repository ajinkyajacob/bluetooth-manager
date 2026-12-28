//! "Start with Windows" support via the per-user Run registry key.
//!
//! Uses `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, so no
//! administrator rights are required.

use std::io;
use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
use winreg::RegKey;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "BluetoothManager";

fn command_line() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --minimized", exe.display()))
}

fn run_key(flags: u32) -> io::Result<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, flags)
}

pub fn is_enabled() -> bool {
    run_key(KEY_QUERY_VALUE)
        .and_then(|k| k.get_value::<String, _>(VALUE_NAME))
        .is_ok()
}

pub fn enable() -> io::Result<()> {
    let cmd = command_line()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "cannot resolve executable path"))?;
    let key = run_key(KEY_SET_VALUE)?;
    key.set_value(VALUE_NAME, &cmd)
}

pub fn disable() -> io::Result<()> {
    let key = run_key(KEY_SET_VALUE)?;
    match key.delete_value(VALUE_NAME) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn set(enabled: bool) -> io::Result<()> {
    if enabled {
        enable()
    } else {
        disable()
    }
}

pub fn command() -> Option<String> {
    command_line()
}
