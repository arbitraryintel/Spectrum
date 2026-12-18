# HS80 dongle HID interfaces (observed 2026-12-17)

Source: `spectrum describe` on the user's own dongle (VID 1B1C, PID 0A6B). The report
descriptors are the device's own public self-description. Roles below are inferences until
confirmed by capture.

| Iface | Usage page/usage | Report IDs (size, excluding ID byte) | Likely role |
|---|---|---|---|
| 4 | ff41 / 0002 | 0x22 in 9 B | Mouse-like input (32 buttons, 2 x 16-bit axes, wheel). Probably a compatibility/OS-facing device |
| 3 Col01 | ff40 / 0006 | 0x11 in 15 B, out 1 B | Keyboard-like input with 3 LED outputs (keyboard lock LEDs) |
| 3 Col02 | 000c / 0001 | 0x0f in 2 B | Consumer control (16-bit usage codes, media keys) |
| 3 Col03 | 000c / 0001 | 0x0e in 1 B | Consumer control: usages 0xE9, 0xEA, 0xE2 = volume up, volume down, mute |
| 3 Col04 | ff42 / 0001 | 0x01 in 63 B, 0x02 out 63 B | **Prime command channel candidate** (request out 0x02, response in 0x01, 64-byte packets) |
| 3 Col05 | ff42 / 0002 | 0x03 in 63 B | Event/notification channel candidate (input only) |
| 3 Col06 | ff58 / 0001 | 0x58 in 63 B, out 63 B | Second bidirectional vendor channel (unknown role) |

## Passive listen, 30 s (2026-12-17; user pressed buttons, exact actions not logged)
Hypotheses only; no commands were sent.
- **ff42/0001, report 0x01:** a 64-byte status packet about every 0.5 s with no input from the user. Fixed layout seen: `01 <b1> 06 00 04 00 00 00 1b 00 00 69 0a 01 10 <16 ASCII chars> 00...`. Bytes 11-12 are `69 0a` = 0x0A69, the HS80 headset's PID (little-endian), so the dongle reports the paired headset. The 16 ASCII characters look like a device ID or serial (redacted here). `<b1>` was 01 for ~27 s and 00 afterwards, right after the events below, so it may mean headset connected / not connected.
- **ff42/0002, report 0x03:** event packets, only when something happened: `03 01 01 a6 00 01 ...` (t=10.6 s), `... a6 00 00` (12.2 s), `... a6 00 01` (13.9 s), then `03 00 01 36 00 00` and `03 00 01 36 00 02` (27.7 s). Byte 1 and byte 3 (a6 vs 36) changed at the same time as the status packet's `<b1>`, so a6/36 may carry a connected flag (0x80).
- **Consumer report 0x0e (000c/0001):** bit 0 = volume up (usage 0xE9), bit 1 = volume down (0xEA), bit 2 = mute (0xE2). Only `01` and `02` were seen, so volume-wheel turns are confirmed. The mute bit has never been seen: there is no mute button (mute comes from the mic boom), so this bit may be the wheel press. Untested.

## Test 3: wheel press and turn (2026-12-18, passive, `listen 30 --changes`)
- **Wheel press is a button, reported only on the vendor channel ff42/0002, report 0x03**, not on the consumer interface (so Windows never sees it):
  - press: `03 01 02 01 00 00 00 00 00 36 e6 03 ...` (byte 2 = 02 event kind "wheel button", byte 3 = 01 down)
  - release: `03 01 02 00 ...` (byte 3 = 00 up), about 0.2 s later in both presses (3.01 s / 3.20 s and 8.68 s / 8.89 s). Hold time is measurable, so short, long and double press can be told apart in software.
  - Compare the boom event `03 01 01 a6 00 <mute>`: byte 2 = 01 is the boom/mute kind, byte 2 = 02 is the wheel button.
- **Wheel turn** is on the consumer interface as before: up = `0e 01` then `0e 00`, down = `0e 02` then `0e 00`. Windows acts on these as volume keys; the mute bit (0x04) never appeared, so the press does not map to it.

## Test 4: wheel event vs Windows volume key (2026-12-18, `spectrum wheelkeys 30`, passive)
- 42 wheel turns (slow and fast) each produced exactly one Windows volume key seen by a low-level keyboard hook. In every pair the headset's HID event came first, by 0.09 to 0.32 ms (typical 0.14 ms), at speeds up to a notch every 40 ms.
- 24 keyboard volume keys had no wheel event within 1.5 s (nearest was 1549 ms away). So "a wheel event in the last few ms" separates headset wheel keys from keyboard keys cleanly.
- Note: the dongle has two 000c/0001 interfaces; only the one with report id 0x0e carries the wheel. A tool must listen on both or select by report id.

## Test 6: per-app volume dropped, press needs software mode (2026-12-18)
- Wheel presses (ff42/0002 `03 01 02 01/00`) arrive only while the headset is in software mode (`02 09 01 03 00 02`); with iCUE closed and no mode frame there were none. The dongle mode frame (`02 08 01 03 00 02`, status 00) alone was not enough; the headset frame alone is enough (user test 2026-12-18: presses arrived, dongle light stayed on, but the headset played no mute/unmute sound in software mode). The headset drops out of software mode by itself, so it is checked and set again about once a second. Hardware mode is restored with the same frames ending `01`.
- The wheel also changes loudness inside the headset/dongle audio path: with the keyboard hook swallowing the wheel's volume keys, no app volume changing (`--step 0`) and the Windows endpoint volume unchanged, Edge still got quieter. Property scans before/after wheel turns (headset 0x00-0x40, dongle 0x00-0x7f, GET only) showed no change except the headset clock counter 0x40 (unsupported dongle properties return stale buffer noise, status 05).
- Decision (user): use the headset's own volume as the wheel default; the per-app volume feature (Tests 4 and 5) was abandoned. The `appwheel` command was replaced by `wheel`, which only runs press actions from `wheel.cfg`.

- Hotkeys sent with SendInput: a plain virtual-key keystroke was received by a Windows RegisterHotKey listener but ignored by Discord's keybind (a real keyboard worked). Sending the same combination as hardware scan codes (`KEYEVENTF_SCANCODE`, `sendkeys --scan`) worked in Discord (user-verified). Hold time 60 ms. `wheel` uses scan codes for `hotkey` actions and plain keys for media/mute.

## Test 5: wheel controls one app (2026-12-18, `spectrum appwheel edge --step 2 --secs 120`, user-verified; later abandoned, see Test 6)
- A low-level keyboard hook swallowed the wheel's volume keys (key down and key up) when a wheel event from the headset had arrived in the last 200 ms (waiting up to 15 ms if the key came first). Wheel events were also used to step the chosen app's audio session volume by 2% via ISimpleAudioVolume.
- Result: about 90 notches in both directions, slow and fast, in clean 2% steps; clamped at 0 and 100%; Windows master volume did not move; no lag; keyboard volume keys still changed master volume; wheel press toggled between app mode and normal mode.
- The audio sessions are matched by process name substring on all active render endpoints (Edge showed 1 session). An app only has a session after it has played audio.

## Test 1: mic boom flip (2026-12-17, headset on, wireless, unmuted; boom flipped up, ~8 s, flipped down)
Correction from the user: the headset mutes when the mic boom is flipped up. There is no mute button; the two events below are the boom going up and down, not button presses.
Confirmed: mute state is reported on **ff42/0002, report 0x03**, as byte 5 of the 64-byte packet.
- t=3.6 s: `03 01 01 a6 00 01 00 00 00 36 e6 03 ...` after the first flip (boom up): byte 5 = 01 (muted)
- t=12.2 s: `03 01 01 a6 00 00 00 00 00 36 e6 03 ...` after the second flip (boom down): byte 5 = 00 (unmuted)
- The 0.5 s status packet on ff42/0001 did not change. The consumer-control channel sent nothing for mute.
- Bytes 1, 3 and 9-11 (`01`, `a6`, `36 e6 03`) stayed constant in this test; their meaning is still unknown.

## Test 2: headset power off, then on (iCUE was running during all tests so far)
- **Power off (t=12.8 s):** two event packets on ff42/0002, `03 00 01 36 00 00` and `03 00 01 36 00 02`, and the 0.5 s status packet's byte 1 changed from 01 to 00. So status byte 1 = headset connected (1) / not connected (0), confirmed. Event packets with byte 1 = 00 and byte 3 = 0x36 seem to be disconnect events (the same pair appeared in the first listen when the headset was turned off).
- **Power on (t=28.1 s):** event `03 00 01 36 00 02`, then connected-style events `03 01 01 0f 00 aa` and `03 01 01 10 00 02` (meaning of 0x0f / 0x10 unknown).
- **Reconnect burst (28.7 to 31.6 s):** about 30 varied 64-byte packets on ff42/0001, then the steady 0.5 s status packet returned with byte 1 = 01. Contents included the vendor ID `1c 1b` and PID `69 0a` (little-endian), an 8-byte value (`09 45 a4 28 fb 36 e6 03`) and other fields. These look like **replies to queries**, but Spectrum sent nothing: iCUE (process running) and its audio service were active and probably queried the dongle on reconnect. We see only the replies, not iCUE's requests. Seeing requests needs a USB capture (Wireshark + USBPcap).

## Notes
- The 63-byte vendor payload sizes match a 64-byte packet with a report ID byte, typical for a request/response protocol.
- No feature reports on any interface.
- Next: `spectrum listen` during button presses and iCUE-driven setting changes (with a USB capture) to see which channel carries what. Do not write to any vendor channel until a command is understood.
