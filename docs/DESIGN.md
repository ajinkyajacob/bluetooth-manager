# Bluetooth Manager — Design

## Goals

- One place to see every **paired** Bluetooth device on Windows 10/11 x64, with **live**
  connected/disconnected status.
- Manual connect/disconnect **where Windows actually allows it**; everything else is clearly
  marked as unsupported instead of faked.
- Tray-first app: tray menu with live status and per-device actions, main window for details,
  preferences and nearby pairing.
- No admin rights, clean separation between the Bluetooth/OS layer and UI/state.

## Stack choice

| Layer | Choice | Why |
| --- | --- | --- |
| Bluetooth/OS | `windows` 0.61 (`WinRT` + a little `Win32` + Core Audio COM) | First-party bindings for `DeviceInformation`, `DeviceWatcher`, `DeviceInformationPairing`, `BluetoothLEDevice`, `IMMDeviceEnumerator`/`IKsControl`, `bluetoothapis`. |
| UI | `eframe` 0.38 / `egui` with `glow` (no wgpu) | Pragmatic immediate-mode GUI, small binary (~6 MB), built-in light/dark. |
| Tray | `tray-icon` 0.29 + `muda` | Maintained tray icon + native menu (Windows `TrackPopupMenu`). |
| Persistence | `serde` + `serde_json` | Tiny prefs file. |
| Autostart | `winreg` | HKCU `Run` value, no admin. |

The toolchain used is the **MSVC** Rust toolchain (Rust 1.98 at the time of writing). The crate is
`edition = "2021"`, so it also builds with older MSVC releases.

## Architecture

```
┌──────────────────────── UI / state (main thread) ────────────────────────┐
│  main.rs (eframe + tray)          store.rs (Store)     model.rs (pure)   │
│    App::logic()  ◄── events ──┐     devices: Vec<Device>   merge_devices │
│    App::ui()     ── Cmd ──┐   │     nearby, pending, msg                  │
└───────────────────────────┼───┼──────────────────────────────────────────┘
                            │   │            mpsc channels
┌───────────────────────────▼───┴──── platform/ backend threads ──────────┐
│  watcher-thread Classic ── DeviceWatcher (AEP, ProtocolId = classic)    │
│  watcher-thread BLE     ── DeviceWatcher (AEP, ProtocolId = LE)         │
│  command worker         ── connect/disconnect/pair/unpair/refresh/scan  │
│     audio.rs  Core Audio topology → IKsControl → KSPROPSETID_BtAudio    │
│     winrt.rs  AEP parsing, pairing, GATT holds                          │
│  scan thread (on demand) ── two DeviceWatchers for unpaired AEPs        │
└─────────────────────────────────────────────────────────────────────────┘
```

### Platform layer (`src/platform`)

- **Enumeration & live status** — two `DeviceWatcher`s in `AssociationEndpoint` kind, one per
  protocol (`e0cbf06c-…` Classic, `bb7bb05e-…` BLE), with the AQS filter
  `(System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True AND System.Devices.Aep.ProtocolId:="{guid}")`
  and additional properties: `IsConnected`, `IsPaired`, `DeviceAddress`, `ContainerId`,
  `SignalStrength`, `Bluetooth.Cod.Major/Minor`, `Bluetooth.Le.Appearance.Category`, `CanPair`,
  `IsPresent`, and the PnP battery property `{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2`.
  - `Added` → full `RawDevice`; `Updated` → patch (only reported properties); `Removed` → drop.
  - Windows pushes `IsConnected` changes through `Updated`, which gives real-time status without
    polling. (`DeviceInformation::FindAllAsync` for AEPs took ~30 s per call on the test PC, so it
    is not used; the watcher fires the `Added` events within a couple of seconds.)
  - `Refresh` sends `Restart` to both watcher threads (`Stop` → `Start`) so Windows re-enumerates
    and pushes fresh `Added` events, and re-enumerates the audio container map.
- **Merging** — `model::merge_devices` groups raw AEP observations by normalized remote address
  (falling back to AEP id when there is no address) so a dual-mode device seen on Classic and BLE
  is one row; connected = connected on either transport. Kind resolution order: Win32 Class of
  Device → BLE appearance → name heuristics.
- **Audio connect/disconnect (`audio.rs`)**
  1. `CoCreateInstance(MMDeviceEnumerator)` → `EnumAudioEndpoints(eRender/eCapture, ALL)`.
  2. `PKEY_Device_ContainerId` of each endpoint is compared with the AEP `ContainerId` of the
     device (they match for Bluetooth audio endpoints, verified on this PC: WH-CH720N container
     `FA656A10-7F0D-5A6A-8DBB-6BD677122556`, NIRVANAA `4D54AFD7-FC5A-5AF4-96AA-32BCD8979727`).
  3. For matching endpoints, activate `IDeviceTopology`, walk `GetConnector` →
     `GetConnectedTo` → `IPart::GetTopologyObject` → `IDeviceTopology::GetDeviceId`. Bluetooth KS
     filter ids start with `{2}.\\?\bth…` (bthenum / bthhfenum).
  4. `IMMDeviceEnumerator::GetDevice(id)` → `Activate<IKsControl>` →
     `KsProperty(KSPROPSETID_BtAudio {7FA06C40-B8F6-4C7E-8556-E8C33A12E54D}, id =
     KSPROPERTY_ONESHOT_RECONNECT(0) / KSPROPERTY_ONESHOT_DISCONNECT(1), flags = GET)`.
     This is the same mechanism used by ToothTray and is what the Windows sound tray does for
     A2DP/HFP endpoints. Both render (A2DP) and capture (HFP) endpoints are targeted.
- **BLE connect/disconnect (`winrt.rs`)** — `BluetoothLEDevice::FromBluetoothAddressAsync` →
  `GetGattServicesAsync()` (uncached; this is what initiates an ATT connection). On success the
  services view + device are kept in a per-worker map so the link is held; disconnect releases
  them. Best effort: Windows' HID/profile stack may hold or drop the link independently, and
  `IsConnected` on the AEP reflects the Windows profile connection, not our GATT hold.
- **Pairing (`winrt.rs`)** — `DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties
  (aep_id, …, AssociationEndpoint)` → `Pairing().Custom()` with a
  `PairingRequested` handler (accepts `ConfirmOnly` / `ConfirmPinMatch`; answers
  `ProvidePin` / `DisplayPin` with `0000`) → `PairWithProtectionLevelAsync(…, Default)`,
  checked against `DevicePairingResultStatus::Paired`. Plain `PairAsync()` (no ceremony
  handler) returned `Failed` (19) for a BLE HID mouse; the custom flow paired it.
  Unpair uses `Pairing().UnpairAsync()` → `DeviceUnpairingResultStatus::Unpaired`.
- **Nearby scan** — two on-demand watchers with `IsPaired := False`, one per protocol; added
  devices are deduplicated by AEP id and shown with a Pair button. Stop scan clears the list.
- **Classic non-audio (`classic.rs`)** — diagnostics only (`BluetoothGetDeviceInfo`,
  `BluetoothEnumerateInstalledServices`). Service-state toggling was evaluated and rejected (see
  below).
- Threading: each backend thread calls `CoInitialize(None)` before WinRT/COM use. A shared `Sink`
  wraps an `mpsc::Sender<Event>` in a `Mutex` and calls a wake callback (`egui::Context::request_repaint`)
  after every event. `App::logic` drains the channel (it also runs while the window is hidden).

### Tray

- Created on the main thread in `App::new` with a programmatically drawn 32×32 icon
  (`icon.rs`: blue rounded square + white Bluetooth rune) — no binary assets in the repo.
- Left click → `TrayIconEvent::Click(Left, Up)` → show + focus the window
  (`with_menu_on_left_click(false)`), right click → native menu.
- Menu is rebuilt whenever the device signature changes (address/connected/actionable):
  `Show`, `Refresh`, separator, one row per paired device (`●/○ Name — Connect/Disconnect`, or a
  disabled `(status only)` row), separator, `Quit`. Device item ids are
  `dev|<Action>|<address>` and are handled by the same `start_action` path as the window.
- A 250 ms repaint pump wakes `App::logic` so tray events are processed while the window is
  hidden (egui 0.38 runs `logic()` without `ui()` for hidden windows).

### UI & state

- `Store` folds `Event`s (`Upsert`/`Patch`/`Removed`/`AudioContainers`/`Nearby*`/`ActionResult`/
  `Note`) into `raw: BTreeMap<aep_id, RawDevice>`, keeps `audio_containers`, and recomputes
  `devices = merge_devices(raw, audio_containers)` on change. `Store::apply` and the merge logic
  are pure and unit tested.
- Main window: top bar (title, counts, Refresh, Scan nearby, Theme), device grid (status dot,
  device, type, link, signal, battery, action button), details panel (badge, Connect/Disconnect,
  Unpair with confirm step, address, link, type, class, appearance, signal, battery, audio,
  control method + explanatory note, container), Nearby unpaired section while scanning, bottom
  bar (checkboxes + action result message).
- `Request` enum queues UI interactions and applies them after rendering (no borrow conflicts).
- Window geometry is persisted as inner size + outer position; restored through
  `ViewportBuilder::with_inner_size/with_position`. Theme is applied with
  `Context::set_theme(ThemePreference)` and stored in prefs.
- Close request → if `close_to_tray`, `ViewportCommand::CancelClose` + `Visible(false)`; Quit from
  the tray closes the app and saves prefs.

### Control matrix rationale (API limits per device class)

| Class | Windows API surface | Decision |
| --- | --- | --- |
| Classic audio (A2DP / HFP) | `IKsControl` + `KSPROPSETID_BtAudio` one-shot reconnect/disconnect on KS filter endpoints; `IMMNotificationClient` not needed because AEP `IsConnected` updates via watcher. | Implemented (Audio). |
| BLE / LE GATT | `BluetoothLEDevice.GetGattServicesAsync` requests a connection; `GattSession.MaintainConnection` / service close releases it. No force-disconnect API. AEP `IsConnected` reflects OS profile state (HID etc.). | Implemented as **best effort** (LeGatt), labelled as such. |
| Classic HID / input / gamepad / phone without audio | `BluetoothSetServiceState` can disable/enable profile services but it is not a connect call and has destructive side effects; WinRT has no connect/disconnect API for these profiles. | **Unsupported — Status only.** |
| Pairing / unpair | WinRT `DeviceInformationPairing.PairAsync/UnpairAsync` (may show Windows UI). | Implemented (bonus, best effort). |

#### Why service-state toggling was rejected

- `BluetoothSetServiceState(ENABLE)` on an already-enabled service fails with
  `ERROR_INVALID_PARAMETER` (87) — it sets a profile flag, it does not "connect".
- A disable→enable re-arm was tried on the test PC's Classic "Pro Controller" (the device's only
  installed service is HID `00001124-…`). Result: Windows dropped the controller's association
  endpoint (it disappeared from the paired AEP list, `BluetoothGetDeviceInfo` reported
  `fRemembered=false`, `services=[]`), and re-enabling the service did not restore the pairing UI
  entry while the device was off. The device remained in the `BTHPORT\Parameters\Devices`
  registry key, but the safe path is to re-pair the controller when it is powered on.
  Given this, the app only exposes status for such devices.

## Verification on the test PC

Environment: Windows 11, 1920×1080 @ 125% scaling, Realtek Bluetooth adapter, MSVC Rust
1.98, VS 2022 Build Tools; ToothTray 0.2.1 running (left untouched).

- **Enumeration** (`btm-cli list`): matched the real paired devices — `LE-WH-CH720N` (Audio,
  Classic, audio endpoint present), `NIRVANAA 751ANC` (Audio, Classic), `Ajinkya's S24 Ultra`
  (Phone, Classic, status only), `GamePadPlus V3` (Input, BLE), `Toad Ergo 4` (Input, BLE),
  plus `Pro Controller` (Gamepad, Classic) before the service-toggle experiment removed its
  pairing entry.
- **Live updates**: watcher `Updated` events were observed live (signal strength, `IsPresent`,
  `IsConnected` changes received from Windows). Both `EnumerationCompleted` events fire ~30 s
  after start, so the CLI waits for "devices arrived and quiet" instead.
- **Audio**: `btm-cli audio-debug` showed the topology chain `Headphones (LE-WH-CH720N)` →
  `{2}.\\?\bthenum#…{0000110b…}` and `Headset (LE-WH-CH720N)` → `{2}.\\?\bthhfenum#…`.
  `Connect` returned `Audio reconnect requested on 2 endpoint(s)` (two KS requests succeeded).
  **Live verification** with the headphones powered on: clicking `Connect` flipped
  `LE-WH-CH720N` to connected — the watcher pushed the change (green dot, "1 connected",
  button became Disconnect, signal refreshed); clicking `Disconnect` flipped it back to
  disconnected ("0 connected", button back to Connect); clicking `Connect` again reconnected it.
  The tray menu reflected the same live state (`● LE-WH-CH720N — Disconnect`).
- **BLE GATT**: `Connect Toad Ergo 4` returned `GATT connected (5 services)` when the mouse was
  advertising; the AEP `IsConnected` stayed false while idle (Windows HID profile not connected),
  consistent with the caveat. `GetGattServicesAsync` can also answer from Windows' GATT cache even
  when the device is not reachable (observed with the off mouse: status `Success`, 5 services,
  while `BluetoothLEDevice.ConnectionStatus` stayed `Disconnected`). `gatt_connect` therefore
  waits briefly for `BluetoothConnectionStatus::Connected` and otherwise returns "Device did not
  connect — it is not advertising…". A live BLE advertisement scan confirmed the off/non-BLE
  mouse emitted no advertisements (other devices did), which is why Windows shows it as paired
  but disconnected.
- **Pairing / BLE mouse re-pair (Toad Ergo 4)**: the mouse came on advertising under a new
  BLE identity (`ef:ee:9c:eb:6f:94`) while Windows still had a stale bond to
  `c1:26:3a:61:14:4d`, so it could never attach. Unpaired the stale entry
  (`btm-cli unpair "Toad Ergo 4"` → `Unpaired`), put the mouse in pairing mode, then
  `btm-cli pair "BluetoothLE#…-ef:ee:9c:eb:6f:94"` → `Paired` via the custom pairing
  ConfirmOnly handler. Windows then created `HID-compliant mouse` and `HID Keyboard Device`
  (both Present, `IsConnected=True`), and the app showed `ef:ee:9c:eb:6f:94 Toad Ergo 4 BLE Input
  connected` (watcher pushed `connected=true signal=-50`). Plain `PairAsync()` had returned
  `Failed` (19) before the custom flow was implemented.
- **Nearby scan**: found `DL_B09W6EJF589A949` (BLE, −92 dBm) and the unpaired controller AEP.
- **GUI (release build)**: launched, rendered 5 paired devices; device selection populated the
  details panel; row **Connect** produced the backend action and result message; **Scan nearby**
  listed the nearby device; theme dropdown switched to Light and persisted `"theme": "light"`;
  "Start with Windows" wrote/removed
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\BluetoothManager` (quoted exe path +
  `--minimized`); closing the window hid it to the tray with the process alive; tray left-click
  showed the window; tray right-click menu showed live per-device rows; tray Connect ran the same
  backend action; tray Quit exited the process.
- **Unit tests**: `cargo test` → 24 passed.
