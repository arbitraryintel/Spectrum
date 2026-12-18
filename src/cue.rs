//! Audio cues played on the headset's own playback endpoint (friendly name containing "HS80"), through WASAPI
//! shared mode:
//! - mute / unmute tones (generated sine blips),
//! - voice prompts "Mic off", "Mic on", "Battery low", "Battery critical".
//!
//! Voice prompts come from the user's own files in `%APPDATA%\Spectrum\voice\` when present
//! (`mic-off`, `mic-on`, `battery-low`, `battery-critical`, as `.wav` or `.mp3`), otherwise from the Windows
//! speech engine (SAPI). No Corsair sounds are used.
//!
//! While Spectrum holds the headset in software mode the headset stays silent when the mic boom is flipped
//! (user test 2026-12-18), which is why Spectrum plays these itself.

use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eRender,
};
use windows::Win32::Media::Speech::{ISpStream, ISpVoice, SPF_IS_NOT_XML, SpStream, SpVoice};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ, STREAM_SEEK_SET};
use windows::core::{GUID, HSTRING};

const NAME_MATCH: &str = "HS80";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    MicOff,
    MicOn,
    BatteryLow,
    BatteryCritical,
}

impl Voice {
    pub const ALL: [Voice; 4] = [Voice::MicOff, Voice::MicOn, Voice::BatteryLow, Voice::BatteryCritical];

    /// File name (without `.wav`) and CLI name.
    pub fn name(self) -> &'static str {
        match self {
            Voice::MicOff => "mic-off",
            Voice::MicOn => "mic-on",
            Voice::BatteryLow => "battery-low",
            Voice::BatteryCritical => "battery-critical",
        }
    }

    /// What the Windows voice says when there is no WAV file.
    pub fn phrase(self) -> &'static str {
        match self {
            Voice::MicOff => "Mic off",
            Voice::MicOn => "Mic on",
            Voice::BatteryLow => "Battery low",
            Voice::BatteryCritical => "Battery critical",
        }
    }

    pub fn from_name(s: &str) -> Option<Voice> {
        Voice::ALL.into_iter().find(|v| v.name() == s)
    }

    /// The user's file for this prompt, if there is one: `<name>.wav`, else `<name>.mp3`.
    pub fn file(self) -> Option<std::path::PathBuf> {
        ["wav", "mp3"].iter().map(|ext| voice_dir().join(format!("{}.{ext}", self.name()))).find(|p| p.exists())
    }
}

static VOICE_DIR: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

/// Use `dir` for the voice files (the `voice_dir` setting); None = the default folder.
pub fn set_voice_dir(dir: Option<std::path::PathBuf>) {
    if let Ok(mut d) = VOICE_DIR.write() {
        *d = dir;
    }
}

/// Where the user's own voice files live: the `voice_dir` setting, else `%APPDATA%\Spectrum\voice`.
pub fn voice_dir() -> std::path::PathBuf {
    VOICE_DIR.read().ok().and_then(|d| d.clone()).unwrap_or_else(|| crate::config::dir().join("voice"))
}

// ---------------------------------------------------------------------------------------------- tones

const TONE_AMPLITUDE: f32 = 0.2;
const NOTE_MS: u32 = 90;
const GAP_MS: u32 = 30;
/// Unmute: rising, bright. Mute: falling and lower, so the two are easy to tell apart (user-approved).
const UNMUTE: [f32; 2] = [660.0, 880.0];
const MUTE: [f32; 2] = [494.0, 330.0];
/// The Windows voice is quieter than full scale so it sits near the tones' loudness.
const SAPI_GAIN: f32 = 0.6;
const SAPI_RATE: u32 = 48_000;

/// Play the mute / unmute tones on a short-lived thread so the caller never waits for audio.
pub fn play_mute_tone(muted: bool) {
    let notes = if muted { MUTE } else { UNMUTE };
    spawn(move || Ok((render_tones(&notes, SAPI_RATE), SAPI_RATE)));
}

/// Play a voice prompt (the user's WAV file, else the Windows voice) on a short-lived thread.
pub fn play_voice(v: Voice) {
    spawn(move || voice_samples(v));
}

fn spawn(make: impl FnOnce() -> Result<(Vec<f32>, u32), String> + Send + 'static) {
    let _ = std::thread::Builder::new().name("spectrum-cue".into()).spawn(move || {
        crate::audio::com_init();
        if let Err(e) = make().and_then(|(s, rate)| play_samples(&s, rate)) {
            crate::config::log(&format!("cue not played: {e}"));
        }
    });
}

/// Mono samples for a voice prompt and their sample rate.
pub fn voice_samples(v: Voice) -> Result<(Vec<f32>, u32), String> {
    if let Some(file) = v.file() {
        match load_file(&file) {
            Ok(s) => return Ok(s),
            Err(e) => crate::config::log(&format!("{}: {e}; using the Windows voice", file.display())),
        }
    }
    speak_scaled(v.phrase())
}

fn speak_scaled(text: &str) -> Result<(Vec<f32>, u32), String> {
    let s = speak(text, SAPI_RATE)?;
    Ok((s.into_iter().map(|x| x * SAPI_GAIN).collect(), SAPI_RATE))
}

/// Decode one of the user's voice files (`.wav` by our parser, anything else by Media Foundation).
fn load_file(file: &std::path::Path) -> Result<(Vec<f32>, u32), String> {
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        std::fs::read(file).map_err(|e| e.to_string()).and_then(|b| parse_wav(&b))
    } else {
        decode_with_mf(file)
    }
}

/// Speak the battery level (wheel action "Say battery level") on a short-lived thread.
/// `None` = level not known.
pub fn play_battery_level(level: Option<(f32, bool)>) {
    spawn(move || battery_level_samples(level));
}

/// The user's level files `battery-<N>.wav|mp3` (N = 0-100, any step) with the closest N, followed by
/// `charging.wav|mp3` when charging; otherwise the Windows voice: "Battery 85 percent, charging".
pub fn battery_level_samples(level: Option<(f32, bool)>) -> Result<(Vec<f32>, u32), String> {
    let Some((percent, charging)) = level else { return speak_scaled("Battery level unknown") };
    let rounded = percent.round().clamp(0.0, 100.0) as u32;
    let closest = level_files().into_iter().min_by_key(|(n, _)| n.abs_diff(rounded));
    if let Some((_, file)) = closest {
        match load_file(&file) {
            Ok((mut s, rate)) => {
                if charging {
                    let extra = ["wav", "mp3"].iter().map(|e| voice_dir().join(format!("charging.{e}"))).find(|p| p.exists());
                    if let Some(c) = extra {
                        match load_file(&c) {
                            Ok((cs, c_rate)) => {
                                s.extend(std::iter::repeat_n(0.0, rate as usize / 8)); // 125 ms pause
                                s.extend(resample(&cs, c_rate, rate));
                            }
                            Err(e) => crate::config::log(&format!("{}: {e}", c.display())),
                        }
                    }
                }
                return Ok((s, rate));
            }
            Err(e) => crate::config::log(&format!("{}: {e}; using the Windows voice", file.display())),
        }
    }
    speak_scaled(&format!("Battery {rounded} percent{}", if charging { ", charging" } else { "" }))
}

/// `battery-<N>` files in the voice folder (N = 0-100), as (N, path).
fn level_files() -> Vec<(u32, std::path::PathBuf)> {
    let Ok(dir) = std::fs::read_dir(voice_dir()) else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_str()?.to_lowercase();
            let n: u32 = p.file_stem()?.to_str()?.strip_prefix("battery-")?.parse().ok()?;
            (matches!(ext.as_str(), "wav" | "mp3") && n <= 100).then_some((n, p))
        })
        .collect()
}

/// Mono samples: each note a sine with 8 ms fades, separated by short gaps.
fn render_tones(notes: &[f32], rate: u32) -> Vec<f32> {
    let note = (rate * NOTE_MS / 1000) as usize;
    let gap = (rate * GAP_MS / 1000) as usize;
    let fade = (rate * 8 / 1000) as usize;
    let mut out = Vec::with_capacity(notes.len() * (note + gap));
    for &hz in notes {
        for i in 0..note {
            let env = (i.min(note - 1 - i) as f32 / fade as f32).min(1.0);
            let t = i as f32 / rate as f32;
            out.push(TONE_AMPLITUDE * env * (2.0 * std::f32::consts::PI * hz * t).sin());
        }
        out.extend(std::iter::repeat_n(0.0, gap));
    }
    out
}

// ---------------------------------------------------------------------------------------------- WAV

/// Parse a PCM (8/16/24/32-bit) or 32-bit float WAV file into mono samples and its sample rate.
fn parse_wav(b: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (mut fmt, mut data) = (None, None);
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32_at(i + 4) as usize;
        let body = i + 8;
        let end = (body + len).min(b.len());
        match id {
            b"fmt " if len >= 16 => fmt = Some(body),
            b"data" => data = Some((body, end)),
            _ => {}
        }
        i = body + len + (len & 1);
    }
    let f = fmt.ok_or("no fmt chunk")?;
    let (d0, d1) = data.ok_or("no data chunk")?;
    let mut tag = u16_at(f);
    let channels = u16_at(f + 2).max(1) as usize;
    let rate = u32_at(f + 4);
    let bits = u16_at(f + 14);
    if tag == 0xFFFE && u32_at(f - 4) >= 40 {
        tag = u16_at(f + 24); // first two bytes of the sub-format GUID
    }
    let bytes = (bits as usize).div_ceil(8);
    if rate == 0 || bytes == 0 {
        return Err("bad fmt chunk".into());
    }
    let sample = |p: usize| -> Option<f32> {
        Some(match (tag, bits) {
            (1, 8) => (b[p] as f32 - 128.0) / 128.0,
            (1, 16) => i16::from_le_bytes([b[p], b[p + 1]]) as f32 / 32768.0,
            (1, 24) => (i32::from_le_bytes([0, b[p], b[p + 1], b[p + 2]]) >> 8) as f32 / 8_388_608.0,
            (1, 32) => i32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as f32 / 2_147_483_648.0,
            (3, 32) => f32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]),
            _ => return None,
        })
    };
    let frame = bytes * channels;
    let mut out = Vec::with_capacity((d1 - d0) / frame);
    let mut p = d0;
    while p + frame <= d1 {
        let mut sum = 0.0;
        for c in 0..channels {
            sum += sample(p + c * bytes).ok_or(format!("unsupported WAV format (tag {tag}, {bits}-bit)"))?;
        }
        out.push(sum / channels as f32);
        p += frame;
    }
    Ok((out, rate))
}

/// Decode an audio file (MP3 and anything else Windows can read) with Media Foundation into mono samples and
/// its sample rate. Asks the source reader for 16-bit PCM at the file's own rate and channel count.
fn decode_with_mf(path: &std::path::Path) -> Result<(Vec<f32>, u32), String> {
    use windows::Win32::Media::MediaFoundation::*;
    const STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("Media Foundation: {e}"))?;
        let result = (|| {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)
                .map_err(|e| format!("cannot open: {e}"))?;
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader.SetStreamSelection(STREAM, true).map_err(|e| e.to_string())?;
            let want = MFCreateMediaType().map_err(|e| e.to_string())?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| e.to_string())?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| e.to_string())?;
            want.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| e.to_string())?;
            reader.SetCurrentMediaType(STREAM, None, &want).map_err(|e| format!("no PCM decoder: {e}"))?;
            let got = reader.GetCurrentMediaType(STREAM).map_err(|e| e.to_string())?;
            let rate = got.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).map_err(|e| e.to_string())?;
            let channels = got.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(|e| e.to_string())?.max(1) as usize;

            let mut pcm: Vec<i16> = Vec::new();
            loop {
                let mut flags = 0u32;
                let mut sample = None;
                reader
                    .ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .map_err(|e| format!("decode: {e}"))?;
                if let Some(s) = sample {
                    let buf = s.ConvertToContiguousBuffer().map_err(|e| e.to_string())?;
                    let mut p = std::ptr::null_mut();
                    let mut len = 0u32;
                    buf.Lock(&mut p, None, Some(&mut len)).map_err(|e| e.to_string())?;
                    let bytes = std::slice::from_raw_parts(p, len as usize);
                    pcm.extend(bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                    let _ = buf.Unlock();
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            if pcm.is_empty() {
                return Err("no audio decoded".into());
            }
            let mono = pcm
                .chunks_exact(channels)
                .map(|f| f.iter().map(|&x| x as f32 / 32768.0).sum::<f32>() / channels as f32)
                .collect();
            Ok((mono, rate))
        })();
        let _ = MFShutdown();
        result
    }
}

// ---------------------------------------------------------------------------------------------- speech

/// SPDFID_WaveFormatEx: "the stream format is the WAVEFORMATEX that follows".
const SPDFID_WAVEFORMATEX: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

/// Say `text` with the default Windows voice into memory: mono samples at `rate`.
fn speak(text: &str, rate: u32) -> Result<Vec<f32>, String> {
    unsafe {
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).map_err(|e| format!("speech engine: {e}"))?;
        let mem = CreateStreamOnHGlobal(Default::default(), true).map_err(|e| e.to_string())?;
        let fmt = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 1,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let sp: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        sp.SetBaseStream(&mem, &SPDFID_WAVEFORMATEX, &fmt).map_err(|e| e.to_string())?;
        voice.SetOutput(&sp, false).map_err(|e| e.to_string())?;
        voice.Speak(&HSTRING::from(text), SPF_IS_NOT_XML.0 as u32, None).map_err(|e| format!("speak: {e}"))?;
        drop(voice);
        drop(sp);

        mem.Seek(0, STREAM_SEEK_SET, None).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            let hr = mem.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut n));
            if hr.is_err() || n == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n as usize]);
        }
        Ok(bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect())
    }
}

// ---------------------------------------------------------------------------------------------- output

enum SampleKind {
    F32,
    I16,
}

/// Play mono samples at `rate` on the headset: resampled (linear) to the endpoint's mix rate and copied to
/// every channel, written as the buffer drains.
fn play_samples(samples: &[f32], rate: u32) -> Result<(), String> {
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
            let out_rate = fmt.nSamplesPerSec;
            let channels = fmt.nChannels as usize;
            let data = resample(samples, rate, out_rate);

            // 200 ms buffer (100 ns units), refilled as it drains.
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, fmt_ptr, None)
                .map_err(|e| format!("audio init: {e}"))?;
            let capacity = client.GetBufferSize().map_err(|e| e.to_string())? as usize;
            let rc: IAudioRenderClient = client.GetService().map_err(|e| e.to_string())?;

            let mut pos = 0usize;
            let mut started = false;
            while pos < data.len() {
                let padding = client.GetCurrentPadding().map_err(|e| e.to_string())? as usize;
                let n = (capacity - padding).min(data.len() - pos);
                if n > 0 {
                    let buf = rc.GetBuffer(n as u32).map_err(|e| e.to_string())?;
                    let part = &data[pos..pos + n];
                    match kind {
                        SampleKind::F32 => {
                            let out = std::slice::from_raw_parts_mut(buf as *mut f32, n * channels);
                            for (f, s) in part.iter().enumerate() {
                                out[f * channels..(f + 1) * channels].fill(s.clamp(-1.0, 1.0));
                            }
                        }
                        SampleKind::I16 => {
                            let out = std::slice::from_raw_parts_mut(buf as *mut i16, n * channels);
                            for (f, s) in part.iter().enumerate() {
                                out[f * channels..(f + 1) * channels].fill((s.clamp(-1.0, 1.0) * 32767.0) as i16);
                            }
                        }
                    }
                    rc.ReleaseBuffer(n as u32, 0).map_err(|e| e.to_string())?;
                    pos += n;
                }
                if !started {
                    client.Start().map_err(|e| e.to_string())?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Let the last buffer play out.
            for _ in 0..50 {
                if client.GetCurrentPadding().unwrap_or(0) == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = client.Stop();
            Ok(())
        })();
        CoTaskMemFree(Some(fmt_ptr as *const _));
        result
    }
}

fn resample(s: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || s.is_empty() {
        return s.to_vec();
    }
    let n = (s.len() as u64 * to as u64 / from as u64) as usize;
    let step = from as f64 / to as f64;
    (0..n)
        .map(|i| {
            let x = i as f64 * step;
            let j = x as usize;
            let t = (x - j as f64) as f32;
            let a = s[j.min(s.len() - 1)];
            let b = s[(j + 1).min(s.len() - 1)];
            a + (b - a) * t
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_length_and_level() {
        let s = render_tones(&MUTE, 48_000);
        assert_eq!(s.len(), 2 * (48_000 * (NOTE_MS + GAP_MS) / 1000) as usize);
        assert!(s.iter().all(|v| v.abs() <= TONE_AMPLITUDE));
        assert_eq!(s[0], 0.0); // starts silent (fade-in)
    }

    fn wav(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&tag.to_le_bytes());
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        let align = channels * bits / 8;
        v.extend_from_slice(&(rate * align as u32).to_le_bytes());
        v.extend_from_slice(&align.to_le_bytes());
        v.extend_from_slice(&bits.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn wav_16bit_stereo_to_mono() {
        // Two frames: (16384, 0) and (-32768, -32768).
        let data = [0x00, 0x40, 0, 0, 0x00, 0x80, 0x00, 0x80];
        let (s, rate) = parse_wav(&wav(1, 2, 22_050, 16, &data)).unwrap();
        assert_eq!(rate, 22_050);
        assert_eq!(s, vec![0.25, -1.0]);
    }

    #[test]
    fn wav_float_mono() {
        let mut data = Vec::new();
        for x in [0.5f32, -0.5] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        let (s, _) = parse_wav(&wav(3, 1, 48_000, 32, &data)).unwrap();
        assert_eq!(s, vec![0.5, -0.5]);
        assert!(parse_wav(b"not a wav").is_err());
    }

    #[test]
    fn resample_length() {
        let s = vec![0.0; 22_050];
        assert_eq!(resample(&s, 22_050, 48_000).len(), 48_000);
        assert_eq!(resample(&s, 48_000, 48_000).len(), 22_050);
    }
}
