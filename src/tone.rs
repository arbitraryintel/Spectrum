//! Mute / unmute cue tones, played on the headset's own playback endpoint (friendly name containing "HS80")
//! through WASAPI shared mode.
//!
//! While Spectrum holds the headset in software mode the headset stays silent when the mic boom is flipped
//! (user test 2026-12-18), so Spectrum plays its own cues instead. The tones are generated here (plain sine
//! blips); no Corsair sounds are used.

use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};

const NAME_MATCH: &str = "HS80";
const AMPLITUDE: f32 = 0.2;
const NOTE_MS: u32 = 90;
const GAP_MS: u32 = 30;
/// Unmute: rising, bright. Mute: falling and lower, so the two are easy to tell apart.
const UNMUTE: [f32; 2] = [660.0, 880.0];
const MUTE: [f32; 2] = [494.0, 330.0];

/// Play the cue on a short-lived thread so the caller never waits for audio.
pub fn play_mute_cue(muted: bool) {
    let notes = if muted { MUTE } else { UNMUTE };
    let _ = std::thread::Builder::new().name("spectrum-tone".into()).spawn(move || {
        crate::audio::com_init();
        if let Err(e) = play(&notes) {
            crate::config::log(&format!("mute tone not played: {e}"));
        }
    });
}

enum SampleKind {
    F32,
    I16,
}

fn play(notes: &[f32]) -> Result<(), String> {
    unsafe {
        let en: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("audio enumerator: {e}"))?;
        let list = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).map_err(|e| e.to_string())?;
        let mut device = None;
        for i in 0..list.GetCount().map_err(|e| e.to_string())? {
            let Ok(dev) = list.Item(i) else { continue };
            let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
            let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) else { continue };
            if v.to_string().contains(NAME_MATCH) {
                device = Some(dev);
                break;
            }
        }
        let dev = device.ok_or("headset playback device not found")?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;

        let fmt_ptr = client.GetMixFormat().map_err(|e| e.to_string())?;
        let result = (|| {
            let fmt: &WAVEFORMATEX = &*fmt_ptr;
            let kind = sample_kind(fmt_ptr).ok_or("unsupported mix format")?;
            let rate = fmt.nSamplesPerSec;
            let channels = fmt.nChannels as usize;
            let samples = render(notes, rate);

            // 1 s buffer (in 100 ns units): the whole cue fits, so it is written once and left to play.
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, fmt_ptr, None)
                .map_err(|e| format!("audio init: {e}"))?;
            let capacity = client.GetBufferSize().map_err(|e| e.to_string())? as usize;
            let frames = samples.len().min(capacity);
            let rc: IAudioRenderClient = client.GetService().map_err(|e| e.to_string())?;
            let buf = rc.GetBuffer(frames as u32).map_err(|e| e.to_string())?;
            match kind {
                SampleKind::F32 => {
                    let out = std::slice::from_raw_parts_mut(buf as *mut f32, frames * channels);
                    for (f, s) in samples.iter().take(frames).enumerate() {
                        out[f * channels..(f + 1) * channels].fill(*s);
                    }
                }
                SampleKind::I16 => {
                    let out = std::slice::from_raw_parts_mut(buf as *mut i16, frames * channels);
                    for (f, s) in samples.iter().take(frames).enumerate() {
                        out[f * channels..(f + 1) * channels].fill((*s * i16::MAX as f32) as i16);
                    }
                }
            }
            rc.ReleaseBuffer(frames as u32, 0).map_err(|e| e.to_string())?;
            client.Start().map_err(|e| e.to_string())?;
            let ms = frames as u64 * 1000 / rate as u64;
            std::thread::sleep(Duration::from_millis(ms + 80));
            let _ = client.Stop();
            Ok(())
        })();
        CoTaskMemFree(Some(fmt_ptr as *const _));
        result
    }
}

/// 32-bit float or 16-bit PCM (plain or WAVE_FORMAT_EXTENSIBLE); anything else is skipped.
unsafe fn sample_kind(fmt: *const WAVEFORMATEX) -> Option<SampleKind> {
    const PCM: u16 = 1;
    const FLOAT: u16 = 3;
    const EXTENSIBLE: u16 = 0xFFFE;
    let f = unsafe { &*fmt };
    let tag = match f.wFormatTag {
        EXTENSIBLE => {
            let ext = unsafe { &*(fmt as *const WAVEFORMATEXTENSIBLE) };
            // The sub-format GUID starts with the plain format tag (KSDATAFORMAT_SUBTYPE_PCM / _IEEE_FLOAT).
            let sub = unsafe { std::ptr::addr_of!(ext.SubFormat).read_unaligned() };
            sub.data1 as u16
        }
        t => t,
    };
    match (tag, f.wBitsPerSample) {
        (FLOAT, 32) => Some(SampleKind::F32),
        (PCM, 16) => Some(SampleKind::I16),
        _ => None,
    }
}

/// Mono samples: each note a sine with 8 ms fades, separated by short gaps.
fn render(notes: &[f32], rate: u32) -> Vec<f32> {
    let note = (rate * NOTE_MS / 1000) as usize;
    let gap = (rate * GAP_MS / 1000) as usize;
    let fade = (rate * 8 / 1000) as usize;
    let mut out = Vec::with_capacity(notes.len() * (note + gap));
    for &hz in notes {
        for i in 0..note {
            let env = (i.min(note - 1 - i) as f32 / fade as f32).min(1.0);
            let t = i as f32 / rate as f32;
            out.push(AMPLITUDE * env * (2.0 * std::f32::consts::PI * hz * t).sin());
        }
        out.extend(std::iter::repeat_n(0.0, gap));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_length_and_level() {
        let s = render(&MUTE, 48_000);
        assert_eq!(s.len(), 2 * (48_000 * (NOTE_MS + GAP_MS) / 1000) as usize);
        assert!(s.iter().all(|v| v.abs() <= AMPLITUDE));
        assert_eq!(s[0], 0.0); // starts silent (fade-in)
    }
}
