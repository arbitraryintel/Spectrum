# Spectrum app (tray + settings window)

Version 0.3.0 (2026-12-18). Two executables are built from one crate:

| Exe | What it is |
|---|---|
| `spectrum-tray.exe` | The app: tray icon, tray menu, settings window. No console window. |
| `spectrum.exe` | The command-line diagnostics (`list`, `battery`, `props`, `wheel`, ...). Unchanged commands, plus `micvol`. |

Build from PowerShell (Git Bash's `link` shadows MSVC `link.exe`):

```powershell
cargo build --release
```

The exes land in `target\release\`. Close the tray app before running CLI commands that write.

## Using it

- Start `spectrum-tray.exe`. A round icon appears in the tray: hollow grey while the headset is not reachable,
  filled with the logo colour (white by default) once it is connected.
- Hover the icon for battery and mic state. Left-click opens the settings window, right-click opens the menu
  (battery, Settings, Wheel press actions on/off, Custom logo colour on/off, Quit).
- Closing the window hides it; the app keeps running. **Quit** in the tray menu restores hardware mode.
- Starting it a second time opens the running app's window. `spectrum-tray.exe --quit` quits the running app
  cleanly (same as the menu's Quit). `--show` opens the window at start. `--force` writes even while iCUE runs
  (not recommended).
- While iCUE or the Corsair services run (`icue.exe`, `corsairgamingaudiocfgservice64.exe`,
  `corsairservice.exe`), the app does not touch the dongle and shows "Waiting: close iCUE". It checks every few
  seconds, and if iCUE starts while Spectrum is connected it releases the headset within about 10 s.

## Settings window

| Section | Control | Where the value lives |
|---|---|---|
| Status line | connection, battery % and charging, mic boom state, software-mode note | read from the headset |
| Logo lighting | Custom logo colour on/off, colour picker | `spectrum.cfg` (the headset reverts to white when frames stop) |
| | Brightness 0-100 % (written when the slider is released) | on the headset (property 0x02) |
| Auto shut-off | Turn off after N minutes idle (checkbox writes on/off, Apply writes the minutes) | on the headset (0x0d, 0x0e) |
| Microphone | Mic volume (Windows scale, shows dB) | Windows endpoint volume, passed to the headset |
| | Play a tone when the mic boom mutes or unmutes (default on) | `spectrum.cfg` (`mute_tones`) |
| Wheel press | Enable, then Short / Long (hold ~0.5 s) / Double press actions; Apply saves | `spectrum.cfg` |
| | Start Spectrum with Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `Spectrum` |

Wheel actions: Nothing, Mute / unmute speakers, Play / pause, Next track, Previous track, Hotkey (keys joined by
`+`, sent as hardware scan codes so Discord sees them; default short press is `f20`), Launch program (command
line). With "Double press" set to Nothing, a short press fires as soon as the wheel is released (no 300 ms wait
for a second press).

Software mode and its side effects (user test 2026-12-18, `spectrum wheel --only headset|dongle`):
- Wheel presses need only the **headset** in software mode. Since v0.3 the dongle stays in hardware mode, so its
  status light stays on (v0.2 put both in software mode and the dongle light went off). On connect, a dongle
  left in software mode by v0.2 is put back in hardware mode.
- In software mode the headset plays no mute / unmute sound when the boom is flipped. Spectrum plays its own
  cue instead (two short generated tones, falling for mute, rising for unmute) on the headset's playback
  device (`src/tone.rs`, WASAPI shared mode), only while it holds software mode. In hardware mode the headset
  beeps by itself.

## Files

`%APPDATA%\Spectrum\`:
- `spectrum.cfg`: settings (created with defaults on first start; edit only while the app is closed).
- `spectrum.log`: what the app did (connects, mode changes, presses, errors). Never contains the headset ID.
  Rotated to `spectrum.old.log` at ~1 MB.

`SPECTRUM_CONFIG_DIR` overrides the folder (used for testing).

## How it works

- `src/device.rs`: HID channels and the decoded frames (`docs/protocol.md`). Only frames copied from captures.
- `src/worker.rs`: one background thread owns the dongle. It connects (refusing while iCUE runs), polls the
  headset every second (presence and mode 0x03), reads battery every 30 s and on battery events, holds software
  mode on the headset while wheel actions or a custom colour are on (set again when the headset drops
  out), sends colour frames every 0.4 s, detects short/long/double presses from the ff42/0002 events, runs the
  actions, applies brightness/auto shut-off (entering software mode just for the write if not holding it), and
  restores hardware mode on quit, on Windows logoff/shutdown, and when iCUE starts.
- `src/app.rs`: Win32 tray icon, menu and window on the main thread; mic volume through
  `src/audio.rs` (IAudioEndpointVolume).
- `src/wheel.rs`: actions, key names, `send_keys` (scan codes for hotkeys), the press detector.
- `src/config.rs`: settings file, log, start-with-Windows.

## Verified (2026-12-18, iCUE closed, headset on charge)

- Build (debug and release), unit tests (action round-trip, press detector, colour parse, defaults).
- Tray app starts, finds the dongle, sees the headset, shows battery 57-58 % (charging), holds software mode.
- Quit (`--quit`) restores hardware mode: `spectrum props 03 03` read 1 on the headset and on the dongle.
- Turning wheel actions off and on releases and re-holds software mode; custom colour on/off runs without errors.
- Wheel Apply rejects an unknown key without saving; a valid one saves to `spectrum.cfg`.
- Mic slider sets the Windows level (80 % read back as -3 dB through `spectrum micvol`), restored to 100 %.

- User test (later on 2026-12-18): wheel presses (short = F20 to Discord, long = mute speakers), headset
  off/on while running, logo colour and brightness from the window, auto shut-off Apply, Quit from the menu.
  The user reported that everything worked.
- Brightness reading 0 % on 2026-12-18 was real: the user had set it to 0 themselves.

- v0.3: `spectrum tone mute` plays on the headset endpoint without errors (mix format accepted). User test in
  the tray app: dongle light stays on, presses work, mute/unmute tones audible and distinct (mute 494 to
  330 Hz falling, unmute 660 to 880 Hz rising; the user approved these pitches).

## Not verified yet

- Nothing open. Start with Windows after a real sign-in, and the hand-over to iCUE when it starts while
  Spectrum is connected, were both verified by the user on 2026-12-18.
