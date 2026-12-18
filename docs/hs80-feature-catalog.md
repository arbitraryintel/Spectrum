# HS80 RGB Wireless: feature catalog

Source: device definition data shipped with the user's own iCUE install
(`devices\hs80.rcc`, `devices\hs80_dongle.rcc`), read statically. Facts only; no
Corsair code or assets are copied. Protocol details still to be confirmed by capturing
the user's own device traffic (clean-room).

## Identity
| Item | Value |
|---|---|
| USB vendor ID | 6940 (0x1B1C) |
| Headset PID | 2665 (0x0A69), HID protocol family "Bragi_headset" |
| Wireless dongle PID | 2667 (0x0A6B), HID protocol family "Bragi_dongle" |
| Enumerator | "Bragi" |
| Link | Wireless RF (Slipstream), pairing "Direct", needs headset turned off to pair |
| Multipoint | Slipstream multipoint mode 3; dongle also lists PlayStation as a supported OS |
| Keep-alive | Device expects a ping about every 60 s (RequiredPingInterval 60000 ms) |

## Connectivity
- Pairing and connection state shown by the dongle status LED (not paired: red rapid blink; pairing: white rapid blink; paired: white solid).
- Separate firmware versions for headset and dongle.
- "Disable encryption" option exists (SupportsDisableEncryption).
- Battery level readable; thresholds: Critical Low <= 15, Low <= 30, Medium <= 50, High <= 97, Charged 100.

## Customization
- **Lighting zones (3 LEDs):** logo, status, mic-mute. Status and mic-mute LEDs are protected (not freely user-colored).
- **Hardware effects:** rainbow, color pulse, color shift, static custom, solid, gradient. Software (real-time RGB) supports the same set; one lighting layer per LED.
- **Brightness:** levels 0 / 33 / 66 / 100 (default 33); device max value 69.
- **Sidetone:** controlled over HID, max level 100.
- **Mic:** boom detection, mic volume, mute indication (muted red #ff0000, unmuted white #ffffff, software-driven).
- **Equalizer:** supported (presets).
- **Power:** sleep mode stored in device, auto shut-off up to 99 min 10 s; lighting can stay managed in power-save.
- **Low-battery reminder intervals (s):** 0, 30, 60, 120, 300, 600.
- **Mute reminder intervals (s):** 0, 5, 10, 15, 20, 30, 60, 120, 300, off.
- **Critical battery:** logo LED turns off; popup supported.
- **Spatial audio:** Dolby Atmos messaging. No built-in surround type.
- Also listed: NVIDIA Maxine (Windows only) and Discord integration. Out of scope.

## Discord integration (inferred, low confidence)
Source: strings and class names in iCUE's separate `modules\DiscordIntegration.dll`; code not read.
- Both the headset and the dongle manifests set `SupportsDiscord: true`, with no further detail.
- The module has a communicator and connection to the Discord desktop app, and a `SET_CERTIFIED_DEVICES` message, which registers the headset as a Discord "certified device".
- It forwards the headset's hardware mic-mute state to Discord (`hardware_mute`, `onMicMuteChanged`).
- Unconfirmed: whether Discord's mute state also drives the headset's mute LED (the manifest's red/white mute colors suggest it could).
- Plan: separate, optional module added after core headset control. Check Discord's current local-RPC docs and whether certified-device registration is open to third-party apps.

## Mic/voice flags seen elsewhere, NOT set for the HS80
The Discord module's string table also lists `SupportsVoicemod`, `SupportsVoicePrompts` and `SupportsMicrophoneSidetoneSynchronization`. The HS80 manifest does not set any of these, so treat them as features of other Corsair devices, not the HS80. The HS80 manifest does set `SupportsMicBoom`, `SupportsMicVolume`, `SupportsMicIndication` (software-based) and `SidetoneControl: Hid`.

## Out of scope (deliberately)
Firmware update path (risk of bricking), Corsair audio driver and 9Ears surround library
(third-party licensed), Maxine, Discord.

## Open questions for the capture phase
- Exact Bragi HID report layout for: battery, sidetone, brightness, effects, EQ, auto-off, mic mute, pairing.
- Whether settings persist in the headset or need re-sending after sleep (manifest says "StoreInDevice" for sleep).
- Whether it's safe to run alongside iCUE (likely not; both would write to the device).
