# Spectrum app (tray + settings window)

Version 0.7.1 (2026-12-24). One portable executable, `spectrum.exe`, does both jobs:

| Run | What it is |
|---|---|
| `spectrum.exe` (no command; `--show`, `--quit`, `--force` allowed) | The app: tray icon, tray menu, settings window. No console window. |
| `spectrum.exe <command>` (`list`, `battery`, `props`, `wheel`, `micvol`, ...) | The command-line diagnostics, printed to the console it was started from. |

It is a Windows-subsystem exe, so `cmd.exe` does not wait for the commands: use `start /wait spectrum.exe battery`
there (PowerShell: `.\spectrum.exe battery | Out-Host`, or redirect the output). The voice set is compiled in, and
`.cargo\config.toml` links the C runtime statically, so the exe needs nothing but Windows itself.

**Installer and updates:** `tools\package.ps1` appends the exe to a copy of `spectrum-setup.exe`
(`src\bin\spectrum-setup.rs`) to make `dist\Spectrum-Setup-<version>.exe`; running it installs per user to
`%LOCALAPPDATA%\Programs\Spectrum` (shortcut, `Uninstall.exe`, HKCU uninstall entry; `/S` = silent; running it again
updates). The update check (`src\update.rs`, settings `update_check` / `update_last`) makes one HTTPS request to the
GitHub releases API when turned on, only ever opens a link under the project's releases page, and installs nothing.

**Portable mode:** an empty file named `portable` (or an existing `spectrum.cfg`) next to the exe makes Spectrum keep
its settings, log and `voice\` folder beside the exe instead of in `%APPDATA%\Spectrum`.

Build from PowerShell (Git Bash's `link` shadows MSVC `link.exe`):

```powershell
cargo build --release
```

The exes land in `target\release\`. Close the tray app before running CLI commands that write.

## Using it

- Start `spectrum.exe`. A round icon appears in the tray: hollow grey while the headset is not reachable,
  filled with the logo colour (white by default) once it is connected.
- Hover the icon for battery and mic state. Left-click opens the settings window, right-click opens the menu
  (battery, Settings, Wheel press actions on/off, Custom logo colour on/off, Quit).
- Closing the window hides it; the app keeps running. **Quit** in the tray menu restores hardware mode.
- Starting it a second time opens the running app's window. `spectrum.exe --quit` quits the running app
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
| | Mute cue: Nothing / Tones / Voice ("Mic off" / "Mic on", default); Test plays it | `spectrum.cfg` (`mute_cue`) |
| Battery alerts | Speak at N % low and M % critical (default 20 / 10); Apply checks and saves | `spectrum.cfg` (`battery_*`) |
| Wheel press | Enable, then Short / Long (hold ~0.5 s) / Double press actions; Apply saves | `spectrum.cfg` |
| | Start Spectrum with Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `Spectrum` |

Wheel actions: Nothing, Mute / unmute speakers, Play / pause, Next track, Previous track, Say battery level
(voice prompt, see below), Hotkey (keys joined by
`+`, sent as hardware scan codes so Discord sees them; default short press is `f20`), Launch program (a
program, document or URL, then its parameters; quote paths with spaces; started by the Windows shell without a
command interpreter, so `&` or `|` are passed to the program as text). With "Double press" set to Nothing, a short press fires as soon as the wheel is released (no 300 ms wait
for a second press).

Software mode and its side effects (user test 2026-12-18, `spectrum wheel --only headset|dongle`):
- Wheel presses need only the **headset** in software mode. Since v0.3 the dongle stays in hardware mode, so its
  status light stays on (v0.2 put both in software mode and the dongle light went off). On connect, a dongle
  left in software mode by v0.2 is put back in hardware mode.
- In software mode the headset plays no mute / unmute sound when the boom is flipped. Spectrum plays its own
  cue instead, only while it holds software mode (in hardware mode the headset beeps by itself): either two
  short generated tones (falling for mute, rising for unmute) or a voice prompt.

Voice prompts and battery alerts (v0.4, `src/cue.rs`):
- Prompts: "Mic off", "Mic on", "Battery low", "Battery critical", "Charging", "Battery fully charged". Each is a voice
  file `mic-off`, `mic-on`, `battery-low`, `battery-critical`, `charging`, `battery-full`, as `.wav` (PCM 8/16/24/32-bit or 32-bit float) or `.mp3` (decoded by
  Windows Media Foundation); any rate, mono or stereo; `.wav` wins if both exist. Without a file, the default
  Windows text-to-speech voice (SAPI) speaks. iCUE's own recordings are not used (clean-room).
- Where files are looked up, file by file: first your own folder (`%APPDATA%\Spectrum\voice\`, or
  `voice_dir = <folder>` in `spectrum.cfg`; no window control, edit the file while the app is closed), then
  the bundled set.
- Bundled set: `voice\` in the repository (107 MP3s, about 5 MB: the prompts above, `charging`, and `battery-0` to
  `battery-100`), generated by the project owner with ElevenLabs. `build.rs` compiles it into the exe, so nothing
  needs to be copied alongside. A `voice\` folder next to the exe (or at the repository root when it runs from
  `target\release`) is looked at first and can replace files.
- Everything plays on the headset's own playback device (WASAPI shared mode), resampled to its mix rate, after
  300 ms of silence so the wireless link is awake. One player thread plays cues one at a time; a mic cue waits
  until the boom has been still for 250 ms, and only the latest position is announced.
- Battery alerts: when the headset is on battery and the level falls to the low or critical threshold, the
  prompt is spoken once. Alerts re-arm when charging starts or the level is 2 % above the threshold again.
  The battery is read every 30 s and on the headset's battery events. Changing the levels re-checks at once.
- "Charging": spoken when the cable is plugged in (within a couple of seconds of the headset reporting it).
  It follows the same on/off setting as the other battery alerts.
- "Battery fully charged": spoken once when the headset reports state 3 (fully charged), or 100 % while
  still charging, after it was seen charging below 100 %. A headset already full on the cable when Spectrum
  starts, a full headset plugged back in, or the level drifting between 99 % and 100 % in state 3 stays
  quiet. Turned on and off with the battery alerts. Unknown battery state values are written to the log.
- Wheel action "Say battery level" (`say-battery`; the user's double press): reads the battery and speaks it.
  With files `battery-<N>.wav|mp3` (N = 0-100, any step, e.g. every 10 %) it plays the one closest to the
  level, taken from the first folder that has any level files (so one announcement never mixes voices), then
  `charging.wav|mp3` if charging and that file exists. Without level files the Windows
  voice says "Battery 85 percent" (", charging").
- Test from the command line: `spectrum say mic-off|mic-on|battery-low|battery-critical|charging|battery-full`, and
  `spectrum say battery <percent> [charging]`.

## Other headsets
**Change headset…** in the settings window lists every playback device Windows can see, each paired with the
microphone of the same physical device. Picking one gives **basic support**:

- headset volume (on the slider that is Brightness for the HS80) and mic volume;
- mute announcements (voice or tones) when the microphone is muted **in Windows**. A mute button that only
  mutes inside the headset is not noticed;
- your own voice files, start with Windows and the update check.

Lighting, battery, auto shut-off and wheel actions are HS80 only and are greyed out. Spectrum sends nothing to
another headset over USB, and iCUE does not need to be closed for it. Pick **Corsair HS80 RGB Wireless** in
the same menu to go back.

The choice is kept in `headset.cfg` (next to `spectrum.cfg`). It only names a driver and two Windows devices,
never bytes to send. The command line does the same: `spectrum headset` lists, `spectrum headset <number>` or
`spectrum headset hs80` chooses (restart the tray app afterwards).

Tried over USB (2026-12-23) with a Cooler Master MH670 and one other headset, with much the same results: both can
be added, and the MH670's mute button does not reach Windows. Not yet tried: a headset on a 3.5 mm jack.

## Headset report
**Headset report…** in the tray menu (command line: `spectrum report`) is for headsets Spectrum has no driver
for, starting with SteelSeries, Logitech G, Razer, Corsair and HyperX. The owner picks the headset, then uses
each control when asked. The report holds the USB ids, the HID report descriptors, the reports the headset sent
at each step and the changes Windows saw in volume and mute. It is saved as `headset-report.txt` next to
`spectrum.cfg` and nothing is uploaded.

It only listens: nothing is written to the headset and keyboard or mouse interfaces are never opened. It leaves
out serial numbers and masks ID-like text, but read it before sharing: it names your audio devices.

It cannot show what the maker's app sends to the headset (lighting, sidetone and the like). That needs a USB
recording, which Spectrum does not do yet.

## Files

`%APPDATA%\Spectrum\`:
- `spectrum.cfg`: settings (created with defaults on first start; edit only while the app is closed).
- `spectrum.log`: what the app did (connects, mode changes, presses, errors). Never contains the headset ID.
  Rotated to `spectrum.old.log` at ~1 MB.
- `voice\`: optional voice files of your own that replace the bundled ones (see above), unless `voice_dir`
  points elsewhere.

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

## Security

Reviewed 2026-12-18 (v0.4.1). Spectrum has no network code, opens no ports and needs no admin rights.
Dependencies: hidapi and Microsoft's `windows` / `windows-sys` crates only.

- **Headset writes:** only the fixed frames from `docs/protocol.md` (mode, brightness, auto shut-off, open
  lighting, colour). Every command passes `device::command_frame`, which accepts only report 0x02 frames of 4 to
  64 bytes addressed to the dongle or headset. Unit tests compare each frame with the captured bytes. Writes are
  refused while iCUE or the Corsair audio service runs (unless `--force`). No firmware commands.
- **Launch action:** started with `ShellExecute` on its own thread, never through `cmd.exe`. The old
  `cmd /C start "" <text>` launcher ran anything after `&` as a second command; a live test (`cargo test --
  --ignored`) checks that this no longer happens.
- **Settings file:** values with line breaks or control characters are refused when saving and ignored when
  reading, so one setting cannot inject another. Files over 64 KB are ignored.
- **Voice files:** at most 16 MB per file and 30 s of decoded audio. The WAV parser bounds-checks every read
  (fuzz-tested on truncated, mutated and random input); sample rates outside 1-384 kHz are refused, NaN or
  infinite samples play as silence. The bundled set is only looked for next to the exe, or at the repository root
  when the exe is in `target\release|debug`; an installed exe never looks two folders up (that could be `C:\`,
  where any user can create files).
- **DLL loading:** both exes call `SetDefaultDllDirectories` first, so later DLLs load only from the exe folder
  and System32, never from the current directory or PATH.
- **Single instance / `--quit`:** a per-session mutex and window messages without data; only programs in the
  same desktop session can send them.
- **Logs:** never contain the headset's ID.

Not covered, by design: anyone who can already write to your `%APPDATA%` (that is, run code as you) can set a
launch action. That is the feature itself, not an escalation.

## Verified (2026-12-18, iCUE closed, headset on charge)

- Tests (v0.4.2): `cargo test` runs 31 unit tests (frames vs. captures, command frame and reply validation, HID
  event parsing over every short buffer, WAV parser fuzzing with 70,000 damaged inputs in debug and release
  builds, settings round trip and injection, launch command splitting, key names, press detector, bundled voice
  set complete, full-charge trigger). `cargo test -- --ignored` adds two live tests: every bundled MP3 decodes to 0.3-10 s of
  non-silent audio, and the launcher runs programs with parameters but not injected commands. Clippy is clean
  apart from one style note. Live on the headset after hardening: `list`, `battery`, `say`, `micvol`, and the tray
  app connecting and holding software mode.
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

- Start with Windows after a real sign-in, and the hand-over to iCUE when it starts while Spectrum is
  connected: verified by the user on 2026-12-18.
- v0.4 "Say battery level" on the wheel's double press with the bundled voice: verified by the user.
- v0.4.1 in daily use (user test, 2026-12-18): "Mic off" / "Mic on" voice prompts on a boom flip, battery
  alerts, and a launch action from a wheel press. The user reported that everything works.

All features are verified; nothing is outstanding. "Battery fully charged" was heard at a real full charge on
2026-12-20 (state 3 at 100.0 %).
