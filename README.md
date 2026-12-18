# Spectrum

A small Windows tray app that controls the **Corsair HS80 RGB Wireless** headset without iCUE.

Spectrum runs in the background, shows the battery in the tray, and gives the headset's settings a compact
window. It was written clean-room from USB captures of the author's own headset: no Corsair code, sounds or
other assets are used.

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
  or previous track, say the battery level, a hotkey (sent as hardware scan codes, so apps like Discord see it) or launching a program.
- **Voice prompts:** "Mic off" / "Mic on" when the mic boom is flipped (or two short tones), and spoken
  "Battery low" / "Battery critical" alerts at levels you choose, and a wheel action that speaks the exact
  battery level ("Battery 73 percent, charging"). Spectrum ships a recorded voice set in `voice\`, made with
  elevenlabs.io ([ElevenLabs](https://elevenlabs.io) free plan: non-commercial use only, see
  [voice/README.md](voice/README.md)). To use your own, put WAV or MP3 files with the same names in
  `%APPDATA%\Spectrum\voice\`; they replace the bundled ones file by file. Without either, the Windows voice
  speaks.
- **Start with Windows**, single instance, and a clean hand-over: when iCUE starts, Spectrum lets go of the
  headset and waits.

Not included: firmware updates, pairing, EQ, sidetone.

## Requirements

- Windows 10 or 11 and the HS80 RGB Wireless with its USB dongle.
- iCUE and the Corsair services closed while Spectrum runs (it waits for them to close by itself).
- To build: [Rust](https://rustup.rs) 1.85 or newer with the MSVC toolchain (Visual Studio Build Tools).

## Build

From PowerShell (in Git Bash, `link` can resolve to the wrong program):

```powershell
cargo build --release
```

This produces two programs in `target\release\`:

| Program | What it is |
|---|---|
| `spectrum-tray.exe` | The app: tray icon, menu and settings window. |
| `spectrum.exe` | A command-line tool for diagnostics and scripting. |

## Use

Start `spectrum-tray.exe`. The tray icon is a hollow grey ring until the headset connects, then a disc in the
logo colour.

- **Left-click** opens the settings window; **right-click** opens the menu.
- **Quit** from the menu puts the headset back in its normal (hardware) mode.
- `spectrum-tray.exe --show` opens the window at start; `--quit` closes a running instance.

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

## Licence

The code is under the [MIT licence](LICENSE). The voice clips in `voice\` are not: they were made with
elevenlabs.io on the free plan and are for non-commercial use only (see [voice/README.md](voice/README.md)).
