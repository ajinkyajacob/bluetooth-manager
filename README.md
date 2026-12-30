# Bluetooth Manager

A lightweight open-source Bluetooth device manager for Windows 10/11 (x64), written in Rust.

It lists every **paired** Bluetooth device (Classic + BLE) in one place, shows **live**
connected/disconnected status, and lets you **connect/disconnect** the devices Windows lets you
control safely — from a main window *and* from a tray menu. No administrator rights required.

![Main window](docs/screenshot-main.png)

## Features

- **Paired device list** (Classic + BLE), merged per device address, with name, address, type
  (Audio, Phone, Gamepad, Input, …), link type, signal strength (dBm), battery (when Windows
  exposes it), and container id.
- **Live status** driven by WinRT `DeviceWatcher` (`Added` / `Updated` / `Removed` on
  `AssociationEndpoint`), so status flips when Windows auto-connects or a device turns on/off —
  no polling.
- **Per-device actions**:
  - **Audio devices** (headphones, headsets, speakers): connect/disconnect via the Windows
    Bluetooth audio driver (`KSPROPSETID_BtAudio` one-shot reconnect/disconnect, same path the
    Windows sound tray uses for A2DP/HFP endpoints).
  - **BLE devices**: connect requests GATT services; disconnect releases the hold (best effort).
  - **Classic HID / phones / controllers without an audio endpoint**: clearly marked
    **Status only** — Windows exposes no safe manual connect/disconnect for these profiles.
    Status is still live.
- **Nearby scan** for *unpaired* devices with a **Pair** button, and **Unpair** for paired
  devices (WinRT `DeviceInformationPairing`; best effort, Windows may prompt).
- **Tray icon** with a live menu: per-device status + Connect/Disconnect, Refresh, Show, Quit.
- **Main window** (egui): device table with status dots, details panel, Nearby unpaired section,
  Refresh, theme switch (System / Light / Dark).
- **Preferences** persisted to `%APPDATA%\bluetooth-manager\prefs.json`: theme, window size and
  position, "closing hides to tray", "start minimized", and "Start with Windows" (HKCU `Run` key
  — per-user, no admin rights).
- **CLI harness** (`btm-cli`) to list/watch devices, trigger connect/disconnect, and dump the
  audio endpoint map.

![Tray menu](docs/screenshot-tray-menu.png)

![Nearby scan](docs/screenshot-scan.png)

## What works and what is limited (honest matrix)

| Device class | Live status | Connect / Disconnect | Notes |
| --- | --- | --- | --- |
| Bluetooth **audio** (A2DP/HFP endpoints) | Yes (AEP `IsConnected`) | Yes — audio endpoint one-shot | Verified live on the test PC: `Connect` flipped `LE-WH-CH720N` to Connected (live watcher update), `Disconnect` flipped it back to Disconnected, and `Connect` reconnected it. |
| **BLE** (GATT) | Yes (AEP `IsConnected` — reflects the Windows profile connection, e.g. HID) | Best effort — GATT services request / release | Connect only reports success after `BluetoothLEDevice.ConnectionStatus` actually becomes Connected; if the device is off/not advertising it reports that instead of trusting Windows' cached GATT services. Windows owns HID connections: it may keep the link or not report it in `IsConnected` for an idle HID device. |
| **Classic HID / input / controller / phone** without an audio endpoint | Yes | **Not supported — "Status only"** | Windows has no safe manual connect/disconnect API for these profiles. See "Why classic HID is status-only" below. |
| Pairing / Unpair | — | Implemented (WinRT custom pairing) | Verified on a BLE mouse (Toad Ergo 4): unpair stale bond → Scan nearby → Pair with the ConfirmOnly ceremony handler → paired, Windows attached `HID-compliant mouse`/`HID Keyboard Device`, app showed Connected live. Plain `PairAsync()` without a ceremony handler fails with `Failed`; the app registers a `PairingRequested` handler (accepts ConfirmOnly / ConfirmPinMatch, answers PIN prompts with 0000). Pairing a device may still need it put in pairing mode. |
| Battery | — | — | Shown when Windows exposes the PnP battery property (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2`, e.g. a BLE mouse). Many Classic devices do not report it. |
| Signal | — | — | Reported by Windows for Classic devices (dBm). |

### Why classic HID is status-only

During testing on Windows 11, toggling a Classic controller's only HID service with
`BluetoothSetServiceState(OHID_SERVICE, disable → enable)` dropped the device's Windows pairing
UI entry (the association endpoint disappeared and `BluetoothGetDeviceInfo` reported
`fRemembered=false`); re-enabling the service did not bring the pairing entry back while the
device was off. That is an unacceptable side effect for a "connect" button, so Bluetooth Manager
deliberately does **not** ship service toggling. Classic HID/phone/controller devices are shown
with live status and a *Status only* label instead. Use Windows Settings or the device's own
button to connect them.

## Requirements

- Windows 10 or Windows 11 (x64).
- [Rust](https://rustup.rs/) with the **MSVC** toolchain
  (`rustup default stable-x86_64-pc-windows-msvc`) and the Visual Studio Build Tools C++
  workload (for `link.exe`). The `windows` crate and eframe work reliably with MSVC.
- No administrator privileges are needed at build time or at runtime.

## Build

```powershell
cargo build --release
```

Binaries:

- `target\release\bluetooth-manager.exe` — GUI + tray app (~6 MB)
- `target\release\btm-cli.exe` — console harness

## Run

```powershell
.\target\release\bluetooth-manager.exe
# or start hidden in the tray:
.\target\release\bluetooth-manager.exe --minimized
# or straight from source:
cargo run --release
```

Click a device row to see details. Click a device in the tray menu (right-click the tray icon)
to connect/disconnect it. Left-click the tray icon to bring the window back. Closing the window
hides it to the tray (configurable).

On Windows 11 new tray icons start in the tray **overflow** flyout (`^`); drag the Bluetooth
Manager icon onto the taskbar if you want it always visible.

### CLI harness

```powershell
btm-cli list [--watch <secs>] [--timeout <secs>]   # list paired devices; --watch streams live changes
btm-cli connect <address|name substring>
btm-cli disconnect <address|name substring>
btm-cli pair <nearby AEP id>                     # pair an unpaired device (custom pairing, ConfirmOnly/PIN)
btm-cli unpair <address|name substring>          # remove a pairing
btm-cli audio-map                                   # audio containers + endpoint names
btm-cli audio-debug <container-guid>                # audio topology chain walk
btm-cli scan <secs>                                 # nearby unpaired devices
btm-cli classic-probe <address>                     # Win32 BluetoothGetDeviceInfo diagnostics
```

## Tests

```powershell
cargo test
```

24 unit tests cover the platform-independent logic: CoD/appearance/name classification, address
handling, merge of Classic+BLE observations per address, patch/upsert/remove store behaviour,
preferences (JSON defaults, corrupt/missing handling, roundtrip), icon rasterisation, audio
container normalisation and the KS property GUID. OS-dependent paths are exercised via
`btm-cli` on real hardware (see [docs/DESIGN.md](docs/DESIGN.md#verification-on-the-test-pc)).

## Layout

```
src/
  model.rs      pure data model: DeviceKind, RawDevice, Device, Control, merge logic (+ tests)
  store.rs      UI state: folds backend events into the merged/sorted device list (+ tests)
  prefs.rs      preferences JSON in %APPDATA%\bluetooth-manager (+ tests)
  autostart.rs  HKCU Run key read/write
  icon.rs       programmatic 32x32 RGBA Bluetooth icon (window + tray)
  logging.rs    file logger (%APPDATA%\bluetooth-manager\bluetooth-manager.log)
  platform/
    mod.rs      backend threads, commands/events, paired watchers, nearby scan
    winrt.rs    AEP property parsing, DeviceWatchers, pairing/unpair, GATT hold
    audio.rs    Core Audio topology walk + KSPROPSETID_BtAudio one-shot reconnect/disconnect
    classic.rs  Win32 bluetoothapis diagnostics
  main.rs       egui window + tray icon/menu (eframe + tray-icon)
  bin/btm-cli.rs console harness
docs/DESIGN.md  architecture, API limits per device type, UX and verification notes
```

## Configuration

`%APPDATA%\bluetooth-manager\prefs.json` — theme (`system`/`light`/`dark`), `close_to_tray`,
`start_minimized`, `autostart` (mirror of the Run key), `window_size`, `window_pos`.
Logs: `%APPDATA%\bluetooth-manager\bluetooth-manager.log`.

## License

MIT — see [LICENSE](LICENSE).
