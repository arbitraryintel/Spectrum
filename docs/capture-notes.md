# Capture notes (clean-room protocol work)

Goal: learn how the HS80 is controlled by observing **our own device's** traffic, then
write our own implementation. Do not copy Corsair code or assets.

## Rules
- Spectrum's own commands are passive until a command is understood: `list`, `describe`, `listen`. Never write to the device speculatively.
- No firmware commands, ever.
- Keep iCUE closed while Spectrum has interfaces open.

## Step 1: passive facts (no extra tools)
1. `cargo run -- describe` dumps each interface's HID report descriptor: report IDs and sizes for the vendor channels (`ff40`, `ff41`, `ff42`, `ff58`).
2. `cargo run -- listen 30` while you press the headset's mute/volume buttons, turn it on/off and plug in the charger. Note which interface and bytes change.

## Step 2: record what iCUE sends (needs a USB capture tool)
- Install Wireshark with USBPcap (ask before installing; it adds a capture driver).
- Capture only the dongle (VID 1B1C, PID 0A6B) while changing ONE setting at a time in iCUE:
  sidetone, brightness, each lighting effect, EQ preset, auto-off, mic volume.
- Log each change with a timestamp in a table: setting, old value, new value, capture time.
- Diff the output reports around each change to find the command and value bytes.

## Step 3: confirm and document
- Replay each learned command from Spectrum only for settings that are easy to reverse (brightness, sidetone), one at a time.
- Record confirmed commands in `docs/protocol.md`: report ID, byte layout, value range, response.
