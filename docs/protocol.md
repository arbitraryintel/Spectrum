# HS80 protocol notes (observed on the user's own device)

Clean-room: facts from USB captures of the user's own hardware. No Corsair code or assets.
Capture: `captures/sidetone2.pcapng`, USBPcap on the controller that holds the dongle (VID 1B1C, PID 0A6B), 86 s.

## Capture hygiene
- The dongle is on its own USBPcap controller. A first capture on a different controller only showed Logitech devices.
- Dongle endpoints seen: 0x00 control, 0x01/0x81 interrupt (HID command channel, 64-byte reports), 0x03/0x83 isochronous (audio).

## Sidetone: standard USB Audio Class, not a Corsair HID command
- iCUE sets sidetone with `SET_CUR` on an audio **Feature Unit** (class request, bmRequestType 0x21, bRequest 0x01).
- `wValue` = 0x0200 (Volume control, channel 0), `wIndex` = 0x0600 (entity/feature unit 6, interface 0), `wLength` = 2.
- Data: signed 16-bit little-endian, units of 1/256 dB.
- Observed ranges while the slider moved (iCUE sends many small steps, about 1 ms apart, when dragging):
  - slider to 0: ends at -42 dB (raw 0xD600)
  - slider to 100: ends at +4 dB (raw 0x0400)
  - slider to 50: settles near -2 dB (raw about -506 to -550)
- Not yet confirmed: that feature unit 6 is the sidetone control and not the mic gain. Check the audio descriptor (config descriptor in the capture, 447 bytes) before writing anything.
- No sidetone traffic on the HID command channel.

## HID command channel (interrupt out 0x01, report 0x02, 64 bytes)
- While iCUE ran, it sent two alternating frames about every 0.5 s for 26 s, answered by the status report 0x01:
  - `02 09 06 00 09 00 00 00 ff 00 00 ff 80 00 ff 00 00 ...`
  - `02 09 06 00 09 00 00 00 ff 00 00 ff 00 00 ff 00 00 ...`
  - Looks like a lighting/keep-alive frame: 3 RGB triplets after an 8-byte header (3 LEDs: logo, status, mic mute). Unconfirmed.
- **Decoded from `captures/lighting.pcapng`** (313 frames, 64 bytes each):
  - Header is always `02 09 06 00 09 00 00 00`.
  - Byte 8 = R, byte 11 = G, byte 14 = B (one colour for the whole headset in every frame seen). Bytes 9, 10, 13 and 15 onward are always 0.
  - Byte 12 alternates 0x00 / 0x80 on every frame. Possibly a frame-parity toggle. Unconfirmed.
  - Timeline matched the user's changes: white at start, red at 6.1 s, green at 12.0 s, blue at 17.6 s.
  - Rainbow (25.2 to 31.9 s) and Color pulse (33 to 40 s) are rendered by iCUE in software: a new frame about every 40 ms, ramping the colour bytes. No separate "effect" command appeared.
  - When nothing changes iCUE re-sends the same frame about every 0.5 s. Whether the headset needs that keep-alive to hold the colour is untested.
  - Each frame gets one 64-byte status reply (`01 01 06 00 01 ...`), 313 replies for 313 frames.
- **Framing seen in `captures/startup.pcapng`** (iCUE launch, about 270 report pairs):
  - Output report 0x02: `02 <dev> <cmd> <args...>`. `dev` 0x08 is the dongle, 0x09 is the headset behind it. Replies arrive on report 0x01: `01 <status> <cmd> ...` followed by the 16-char ID.
  - Before the first colour frame iCUE sent, to the headset: `02 09 01 03 00 02` (set property 0x03 to 00 02; probably "software lighting mode"), then `02 09 0d 00 01` (open handle 00, resource 0001; probably the lighting resource). Colour frames `02 09 06 00 09 00 00 00 <9 bytes>` look like "write to the open handle": handle 00, length 9 (u32 LE).
  - A first test that sent only colour frames (no setup) did nothing visible, which fits.
  - Not seen yet: how iCUE closes the handle or restores hardware mode (`02 09 05 01` appears near startup but its role is unclear).
- **Confirmed on the device (`spectrum color 255 0 0 --secs 10`, iCUE closed):** the two setup frames plus colour frames turned the headset red. A while after the frames stopped it went back to white by itself, so no restore command is needed for lighting and the 0.5 s keep-alive probably matters (timeout not measured).
  - Replies seen: setup 1 `01 01 01 00 02 ...`, setup 2 `01 01 0d 03 04 ...`, colour frame `01 01 06 00 04 ...`. In iCUE's capture the open-handle reply had 00 in byte 3 where ours had 03, and the frames still worked. Meaning of byte 3 and byte 4 is unknown (a repeat run would show whether 03 means "already open").
- **Brightness (`captures/brightness.pcapng`)** is a property, not part of the colour frames (colour bytes stayed 255 throughout).
  - Set: `02 09 01 02 00 <lo> <hi>` = SET property 0x02, then a pad byte 00, then a u16 little-endian value. The same form fits the mode set above (`01 03 00 02` = property 0x03, value 2).
  - Get: `02 09 02 02`; the reply is `01 01 02 00 <lo> <hi> ...` with the current value.
  - Value scale 0 to 1000 (tenths of a percent): iCUE 33 = 330 (0x014A), 66 = 660 (0x0294), 100 = 1000 (0x03E8), 0 = 0.
  - iCUE polls with a GET about every 0.12 s for about 0.5 s after each SET. The SET reply is `01 01 01 00 ...`.
  - Not yet checked: whether the value persists on the headset after iCUE quits, and whether our own SET works without the software-mode setup.
- **Confirmed on the device (`spectrum brightness 50`, iCUE closed):**
  - A bare brightness SET was rejected: reply `01 01 01 09 ...`. Byte 3 of a reply looks like a status code: 00 = accepted, 09 = rejected (here: not in software mode). 03 on the open-handle reply earlier is unexplained.
  - After the mode SET (`02 09 01 03 00 02`, reply `01 01 01 00`), the brightness SET (`02 09 01 02 00 f4 01`) was accepted, GET read back 0x01F4 = 500, and the LEDs dimmed.
  - The headset reported 1000 (100%) before the change. Whether the value survives after the app exits, or after iCUE restarts, is not yet checked.
- Brightness persists on the headset: after setting 50% and exiting the tool, the next run read 500 back.
- Per-LED colour: iCUE only lets the user colour the logo, so every capture holds one colour. Whether the status and mic-mute LEDs are app-controllable at all is unknown. Bytes 9, 10, 13 and 15+ of the colour frame never changed in any capture. No capture was made, and probing those bytes would be guessing, so it is parked.
- **Auto shut-off (`captures/autooff.pcapng`)** uses two properties, same SET form as brightness (`02 09 01 <prop> 00 <value LE>`):
  - Property 0x0d = enable flag: `02 09 01 0d 00 00` = off, `02 09 01 0d 00 01` = on.
  - Property 0x0e = timeout in milliseconds, u32 little-endian after the pad byte: `02 09 01 0e 00 <b0> <b1> <b2> <b3>`.
  - Observed: off sent only the flag = 0. 5 min = 300000 = `e0 93 04`, 10 min = 600000 = `c0 27 09`, 30 min = 1800000 = `40 77 1b`, 60 min = 3600000 = `80 ee 36`. For a timeout iCUE sends the flag = 1, then the value.
  - iCUE's UI has a toggle plus a minutes field that disappears when the toggle is off. The 600000 sent just before the 5-minute value was the toggle being switched back on, which restores the remembered 10 minutes (confirmed by the user). So "toggle on" = flag 1 + the stored timeout.
  - All replies were `01 01 01 00 ...` (accepted). Not yet checked: whether the SET needs software mode, how GET reads these back, or the maximum accepted value.
- iCUE's HS80 device settings page (screenshots from the user) lists the other settings still to capture: Mic Boost (slider), Voice Prompts (toggle), Disable LED When Mic is Active (toggle), Slipstream wireless polling rate (shown as 800 Hz / 1.25 ms, read-only in the UI), USB receiver pairing (button). "Show Battery Gauge in Notification area" is a software setting. Firmware is v5.8.48 (updates out of scope).
- **Confirmed on the device (`spectrum autooff 30`, iCUE closed):**
  - GET works for both properties: `02 09 02 0d` returns the flag at reply byte 4, `02 09 02 0e` returns the timeout in ms as a u32 LE at reply bytes 4..8.
  - Like brightness, the SETs are rejected (`01 01 01 09`) unless the software-mode SET (`02 09 01 03 00 02`) comes first. With it, all three replies were `01 01 01 00` and the read-back showed flag 1 and 1800000 ms.
  - The flag read 0 before the test even though iCUE's capture ended with it on; the user's iCUE had probably been left off. The stored timeout (10 min) survived while the flag was off.
- Pattern so far: every SET to the headset (brightness, auto shut-off, colour) needs software mode first. Settings that stay in effect on the device: brightness, auto shut-off. Colour reverts on its own.
- **Property scan (read-only GET of 0x00 to 0x20, iCUE closed):** status 05 = unknown/unsupported property (value 0); status 00 = valid.
  - 0x02 = 0 (brightness read 1000 earlier; possibly mode dependent), 0x03 = 1 (mode reads hardware when we are not holding software mode), 0x0d = 1 and 0x0e = 600000 (auto shut-off flag and timeout), 0x0f = 700 (unknown), 0x10 = 2 (unknown), 0x11 = 0x1b1c (Corsair VID), 0x12 = 0x0a69 (HS80 PID), 0x13 = `05 08 30` (matches the firmware shown by iCUE, v5.8.48), 0x17 = 0 (valid, unknown).
  - Toggling Voice Prompts off in iCUE changed nothing in 0x00 to 0x20 (the two snapshots were identical). Together with the empty Voice Prompts capture, either the setting lives outside that range, or iCUE does not write it to the headset. The manifest does not flag voice prompts for the HS80.
- **Three-way scan of 0x00 to 0x40 (baseline, Voice Prompts off, Disable LED When Mic is Active off):** no property changed except 0x40, which differs on every scan and rises over time (0x00da8f22, 0x00db349a, 0x00dc5ba4), so it looks like a clock or counter. 0x3a = 1 is valid but did not change. Conclusion: neither toggle is stored in a headset property in 0x00 to 0x40. Consistent with the manifest, which calls the mic indication software-based and does not flag voice prompts for the HS80. Treat both as iCUE-side settings.
- **Battery (confirmed by 3 readings):** GET property 0x0f = battery level in tenths of a percent (700, 690, 670 over time; iCUE only shows "High"). GET property 0x10 = 2 on battery, 1 with the charge cable plugged in (the user's readings, cable in the middle one), 3 when fully charged on the cable (2026-12-20: reported at 100.0 %, and stays 3 while the level then drifts to 99.0 %). Read-only, no software mode needed.
- **Mic Boost (`captures/micboost.pcapng`, decoded 2026-12-18): nothing goes to the headset.**
  - Over the 28 s drag there were no USB Audio class requests and no new HID writes, only the usual lighting keep-alive and device enumeration.
  - The headset's own mic gain (feature unit 3) tops out at 0 dB, and Windows already has it at 100 % (0 dB).
  - The mic endpoint's effect chain in the registry (FxProperties) is "Corsair Audio Input Effects", the `CORSAIRGAMINGAPO` audio processing object. So iCUE's boost is digital gain applied on the PC by Corsair's driver-side APO, which is out of scope.
- **EQ: skipped.** iCUE disables the equalizer and presets while the user's headset sound is controlled by Windows Spatial Sound (the user runs Dolby Atmos for Headphones, which iCUE reports that way). The EQ is also a PC-side feature of the Corsair audio driver, which is out of scope. The same iCUE page shows two General sliders, Mic Vol and Sidetone, so Mic Vol is a candidate USB-audio control like sidetone, not yet captured.
- **Mic Vol (`captures/micvol.pcapng`) is a standard USB Audio Class volume control, like sidetone:** `SET_CUR` class request (bmRequestType 0x21, bRequest 0x01), `wValue` 0x0201 (volume, channel 1), `wIndex` 0x0300 (feature unit 3, interface 0), 2 bytes, signed 16-bit LE in 1/256 dB. Nothing was sent on the HID channel (only the usual lighting keep-alive).
  - Range seen: -36 dB (raw -9216) at the minimum, 0 dB at the maximum. The slider is not linear in dB: the middle position ended near -8.5 dB. iCUE sends 25 to 70 small steps per drag, about 1 ms apart.
  - Comparison: sidetone is feature unit 6, channel 0 (`wValue` 0x0200, `wIndex` 0x0600), range -42 dB to +4 dB. Both are plain audio volume controls, so Windows can also set them through its audio APIs. Not yet checked: which audio topology (capture endpoint or a playback mixer) each unit belongs to; the audio descriptor was not in this capture.
- **Mic Vol via Windows (confirmed):** the capture endpoint "Headset Microphone (CORSAIR HS80 RGB Wireless Gaming Headset)" reports -36..0 dB in 1 dB steps, matching feature unit 3. Setting it to -18 dB through the Windows endpoint-volume API (IAudioEndpointVolume) read back -18 dB and moved iCUE's Mic Vol slider, so the Windows level reaches the headset. No raw USB or HID command is needed for mic volume. The playback endpoint "Headset Earphone" is -64..0 dB in 2 dB steps (not captured). Sidetone has no endpoint of its own in the list; it is probably another part (feature unit 6) in the topology of one of these devices.
- **Windows audio topology of the dongle (read-only walk via DeviceTopology, USB interface MI_00):** microphone path is Headset Microphone connector, ADC 0x20000, then Mute 0x20001, Volume 0x20002 (Mic Vol), a sample-rate converter, then Capture. A second branch from the same ADC runs Mute 0x20007, Volume 0x20008, SuperMix 0x2000a into a Sum 0x2000b, where it is mixed with the playback stream (SRC 0x20004, SuperMix 0x20009). The Sum then feeds Mute 0x20005, Volume 0x20006 (playback master), DAC 0x2000c and Headset Earphone. That mic-into-playback branch is the sidetone path, so Volume 0x20008 is the best candidate for sidetone (unconfirmed; the USB entity id to node id mapping is not known).
  - `IPart::Activate` for IAudioVolumeLevel on these Volume parts failed with E_NOINTERFACE (shown as an invalid cast), so levels and ranges could not be read this way. Next options: Kernel Streaming property calls on the node ids, or leave sidetone out.
- Not yet seen: hardware effects.
- **2026-12-18 (app build):** GET brightness (0x02) returned 0 both in hardware mode and right after the software-mode SET, after iCUE had been running earlier that day; earlier sessions read 1000 and 500. Resolved: the user had set brightness to 0 themselves, so the GET reads the real value (0 = logo off). Mode GET (0x03) reads 1 on headset and dongle after the app restores hardware mode, so the restore frames work.
- Status response (report 0x01, same as the passive listen): `01 01 06 00 01 00 00 00 1b 00 00 69 0a 01 10 <16-char ID> ...`

## Next
- Capture one setting at a time: brightness, each lighting effect (watch the 0x09 frames), EQ preset, mic volume, auto shut-off.
- Do not send anything to the device until the command is understood and easily reversible.
