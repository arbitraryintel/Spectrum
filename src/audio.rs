//! Mic volume through the Windows endpoint-volume API (IAudioEndpointVolume) on the capture endpoint
//! "Headset Microphone (CORSAIR HS80 RGB Wireless Gaming Headset)". Windows passes the level on to the
//! headset's own mic volume control (USB feature unit 3, -36..0 dB), confirmed in docs/protocol.md.
//!
//! Call from a thread that has initialised COM (`com_init`).

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{DEVICE_STATE_ACTIVE, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, STGM_READ};

/// Text that identifies the headset's endpoints in their Windows friendly name.
const NAME_MATCH: &str = "HS80";

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

pub struct Mic {
    vol: IAudioEndpointVolume,
    pub name: String,
}

impl Mic {
    /// Find the headset's active capture endpoint.
    pub fn find() -> Result<Mic, String> {
        unsafe {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("audio enumerator: {e}"))?;
            let list = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE).map_err(|e| e.to_string())?;
            for i in 0..list.GetCount().map_err(|e| e.to_string())? {
                let Ok(dev) = list.Item(i) else { continue };
                let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
                let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) else { continue };
                let name = v.to_string();
                if name.contains(NAME_MATCH) {
                    let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
                    return Ok(Mic { vol, name });
                }
            }
        }
        Err("Headset microphone not found (is the dongle plugged in?)".into())
    }

    /// Level 0.0-1.0 on Windows' own scale (the same as the Sound settings slider).
    pub fn level(&self) -> Result<f32, String> {
        unsafe { self.vol.GetMasterVolumeLevelScalar().map_err(|e| e.to_string()) }
    }

    pub fn set_level(&self, level: f32) -> Result<(), String> {
        if !level.is_finite() {
            return Err("invalid level".into());
        }
        unsafe { self.vol.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()).map_err(|e| e.to_string()) }
    }

    /// Level in dB (the headset's range is -36..0 dB).
    pub fn db(&self) -> Result<f32, String> {
        unsafe { self.vol.GetMasterVolumeLevel().map_err(|e| e.to_string()) }
    }

    pub fn set_db(&self, db: f32) -> Result<(), String> {
        if !db.is_finite() {
            return Err("invalid level".into());
        }
        unsafe { self.vol.SetMasterVolumeLevel(db, std::ptr::null()).map_err(|e| e.to_string()) }
    }

    pub fn range_db(&self) -> Result<(f32, f32, f32), String> {
        let (mut lo, mut hi, mut step) = (0f32, 0f32, 0f32);
        unsafe { self.vol.GetVolumeRange(&mut lo, &mut hi, &mut step).map_err(|e| e.to_string())? };
        Ok((lo, hi, step))
    }
}
