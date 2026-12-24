# Spectrum

A small Windows tray app that controls the **Corsair HS80 RGB Wireless** headset without iCUE.

Spectrum runs in the background, shows the battery in the tray, and gives the headset's settings a compact
window. It was written clean-room from USB captures of the author's own headset: no Corsair code, sounds or
other assets are used.

**Version 0.7.1.** Says "Charging" when you plug in the cable. Version 0.7.0 added **Headset report…** in the tray menu: a read-only record of what a headset without a
Spectrum driver exposes and sends, the first step towards supporting it. Version 0.6.0 added basic support for other headsets (volume, mic volume, mute announcements) through
**Change headset…**. Version 0.5.1 fixed the mic voice prompts being silent or playing over each other. Since
0.5.0 Spectrum is a single portable `spectrum.exe` (tray app and command-line tool in one, voice set built in),
with a per-user installer and an optional update check. Version 0.4.2 added a "Battery fully
charged" voice prompt; 0.4.1 added security hardening and a test suite. See [Security](#security).

> Not affiliated with or endorsed by Corsair. "Corsair", "iCUE" and "HS80" are trademarks of their owners.
> Tested with one HS80 RGB Wireless (firmware 5.8.48) on Windows 11. Use at your own risk.

<p>
  <img src="docs/images/settings.png" alt="Spectrum settings window" width="462">
  &nbsp;
  <img src="docs/images/tray-menu.png" alt="Spectrum tray menu" width="225" align="top">
</p>

## Features

- **Battery** level and charging state in the tray icon tooltip and menu.
- **Logo lighting:** custom colour and brightness.
- **Auto shut-off:** on/off and the idle time in minutes.
- **Mic volume**, through Windows (the headset's own -36 to 0 dB range).
- **Wheel press actions** for a short press, a long press and a double press: mute speakers, play/pause, next
  or previous track, say the battery level, a hotkey (sent as hardware scan codes, so apps like Discord see it) or
  launching a program, document or URL (quote paths that contain spaces, e.g.
  `"C:\Program Files\App\app.exe" --option`).
- **Voice prompts:** "Mic off" / "Mic on" when the mic boom is flipped (or two short tones), and spoken
  "Battery low" / "Battery critical" alerts at levels you choose, "Charging" when you plug in, "Battery fully charged" when charging
  finishes, and a wheel action that speaks the exact
  battery level ("Battery 73 percent, charging"). Spectrum ships a recorded voice set in `voice\`, made with
  elevenlabs.io ([ElevenLabs](https://elevenlabs.io) free plan: non-commercial use only, see
  [voice/README.md](voice/README.md)). To use your own, put WAV or MP3 files with the same names in
  `%APPDATA%\Spectrum\voice\`; they replace the bundled ones file by file. Without either, the Windows voice
  speaks.
- **Start with Windows**, single instance, and a clean hand-over: when iCUE starts, Spectrum lets go of the
  headset and waits.

Not included: firmware updates, pairing, EQ, sidetone, and Mic Boost. iCUE's Mic Boost is extra gain applied on
the PC by Corsair's audio driver, not a headset setting; use your chat app's input volume instead (Discord's goes
up to 200 %).

Other headsets get basic support (volume, mic volume, mute announcements): **Change headset…** in the settings
window. See docs/app.md.

## Requirements

- Windows 10 or 11 and the HS80 RGB Wireless with its USB dongle.
- iCUE and the Corsair services closed while Spectrum runs (it waits for them to close by itself).
- To build: [Rust](https://rustup.rs) 1.85 or newer with the MSVC toolchain (Visual Studio Build Tools).

## Build

From PowerShell (in Git Bash, `link` can resolve to the wrong program):

```powershell
cargo build --release
```

This produces one portable program, `target\release\spectrum.exe` (about 6 MB, no installer, no extra
runtime). The recorded voice set is built into it, so copy that single file anywhere and run it.

| Run | What it does |
|---|---|
| `spectrum.exe` | The app: tray icon, menu and settings window. |
| `spectrum.exe battery`, `list`, ... | The command-line tool for diagnostics and scripting. |

The exe is a Windows-subsystem program (so the tray app never opens a console). From a terminal it still prints
to that terminal, but `cmd.exe` does not wait for it: use `start /wait spectrum.exe battery` there, or
`.\spectrum.exe battery | Out-Host` in PowerShell.

**Installer:** `powershell -File tools\package.ps1` builds `dist\Spectrum-Setup-<version>.exe`: a per-user installer
(no administrator rights) that puts Spectrum in `%LOCALAPPDATA%\Programs\Spectrum`, adds a Start Menu shortcut and
an "Apps & features" entry, and can update or remove it later. `/S` runs it silently. Your settings are never deleted.

**Update check:** off by default. "Check for updates daily" (or "now") in the settings window asks GitHub for the
newest release and opens its page in your browser; nothing is downloaded or installed automatically.

**Portable mode:** create an empty file named `portable` next to the exe and Spectrum keeps its settings, log
and your own `voice\` folder there instead of in `%APPDATA%\Spectrum`.

### Tests

```powershell
cargo test
```

The 30 unit tests need no headset. They check every command frame against the recorded captures, the parsers
(including fuzzing the WAV reader with 70,000 damaged files), the settings file, launch commands and the press
timing. Two more tests run real programs and decode every bundled voice file:

```powershell
cargo test -- --ignored
```

## Use

Start `spectrum.exe`. The tray icon is a hollow grey ring until the headset connects, then a disc in the
logo colour.

- **Left-click** opens the settings window; **right-click** opens the menu.
- **Quit** from the menu puts the headset back in its normal (hardware) mode.
- `spectrum.exe --show` opens the window at start; `--quit` closes a running instance.

Settings are kept in `%APPDATA%\Spectrum\spectrum.cfg`, with a log in `spectrum.log` next to it. Brightness
and auto shut-off are stored on the headset itself, and mic volume by Windows.

### Command line

Close the tray app before using commands that write to the headset.

```powershell
spectrum battery                 # battery level and state
spectrum brightness 50           # set brightness (no value: read it)
spectrum autooff 15              # auto shut-off after 15 minutes (off: disable)
spectrum color 255 0 0 --secs 10 # show a colour for 10 seconds
spectrum micvol 80               # mic volume, 0-100 or e.g. -6dB
spectrum wheel                   # run the wheel press actions from wheel.cfg
spectrum tone mute               # play the mute tones on the headset
spectrum say battery-low         # play a voice prompt on the headset
spectrum say battery 73 charging # speak a battery level, as the wheel action does
spectrum list                    # list the headset's HID interfaces
```

Run `spectrum` with an unknown command to see the full list.

## How it works

The dongle exposes a vendor HID channel. Spectrum reads and writes headset properties over it (battery,
brightness, auto shut-off, mode), sends lighting frames, and listens for wheel and mic-boom events. Wheel
presses only arrive while the headset is in "software mode", so Spectrum holds that mode while wheel actions or
a custom colour are on, and restores hardware mode when it quits.

Details are in [`docs/`](docs):

- [`docs/app.md`](docs/app.md): the app, its settings, its [security notes](docs/app.md#security) and what has
  been verified.
- [`docs/protocol.md`](docs/protocol.md): the decoded protocol.
- [`docs/hid-interfaces.md`](docs/hid-interfaces.md): the dongle's HID interfaces and the wheel.

## Security

Spectrum opens no ports and needs no admin rights. Its only network use is the update check, which is off by default. Its only dependencies are hidapi and
Microsoft's `windows` crates.

- It sends the headset only the fixed command frames recorded from iCUE, never firmware commands, and refuses to
  write while iCUE or the Corsair services run.
- Programs started from the wheel go straight to Windows, not through `cmd.exe`, so characters like `&` in the
  setting can't run extra commands.
- Settings that contain line breaks are refused, so one setting can't slip in another.
- Voice files are size-limited and read with bounds-checked parsers.
- DLLs are loaded only from the program's folder and System32.

Details are in [docs/app.md](docs/app.md#security).

## Licence

The code is under the [MIT licence](LICENSE). The voice clips in `voice\` are not: they were made with
elevenlabs.io on the free plan and are for non-commercial use only (see [voice/README.md](voice/README.md)).
