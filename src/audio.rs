//! Headset volume and mic volume through the Windows endpoint-volume API (IAudioEndpointVolume), on the
//! endpoints of the headset in use (`profile.rs`). For the HS80, Windows passes the mic level on to the
//! headset's own control (USB feature unit 3, -36..0 dB), confirmed in docs/protocol.md.
//!
//! Call from a thread that has initialised COM (`com_init`).

use crate::profile::{self, Profile};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_ContainerId, PKEY_Device_FriendlyName};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, STGM_READ};

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// The active endpoints of one direction: (friendly name, container id, device). Endpoints of the same physical
/// device share the container id.
pub fn endpoints(flow: EDataFlow) -> Result<Vec<(String, String, IMMDevice)>, String> {
    let mut out = Vec::new();
    unsafe {
        let en: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("audio enumerator: {e}"))?;
        let list = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).map_err(|e| e.to_string())?;
        for i in 0..list.GetCount().map_err(|e| e.to_string())? {
            let Ok(dev) = list.Item(i) else { continue };
            let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
            let Ok(name) = store.GetValue(&PKEY_Device_FriendlyName) else { continue };
            let container = store.GetValue(&PKEY_Device_ContainerId).map(|v| v.to_string()).unwrap_or_default();
            out.push((name.to_string(), container, dev));
        }
    }
    Ok(out)
}

/// The headsets that can be added: one per playback endpoint, with the microphone of the same physical device
/// if it has one. The HS80 is left out (it has its own entry).
pub fn headsets() -> Result<Vec<Profile>, String> {
    let mics = endpoints(eCapture)?;
    let hs80 = Profile::hs80();
    Ok(endpoints(eRender)?
        .into_iter()
        .filter(|(name, ..)| !hs80.matches(&hs80.speaker, name))
        .map(|(name, container, _)| {
            let mic = mics.iter().find(|m| !container.is_empty() && m.1 == container).map_or("", |m| m.0.as_str());
            Profile::windows(&name, mic)
        })
        .collect())
}

pub struct Endpoint {
    vol: IAudioEndpointVolume,
    pub name: String,
}

impl Endpoint {
    /// Every active endpoint of one direction.
    pub fn all(flow: EDataFlow) -> Result<Vec<Endpoint>, String> {
        Ok(endpoints(flow)?
            .into_iter()
            .filter_map(|(name, _, dev)| {
                unsafe { dev.Activate(CLSCTX_ALL, None) }.ok().map(|vol| Endpoint { vol, name })
            })
            .collect())
    }

    /// The active microphone of the headset in use.
    pub fn mic() -> Result<Endpoint, String> {
        let p = profile::active();
        Endpoint::find(eCapture, &p, &p.mic, "Headset microphone not found (is it plugged in?)")
    }

    /// The active playback endpoint of the headset in use.
    pub fn speaker() -> Result<Endpoint, String> {
        let p = profile::active();
        Endpoint::find(eRender, &p, &p.speaker, "Headset playback device not found (is it plugged in?)")
    }

    fn find(flow: EDataFlow, p: &Profile, wanted: &str, missing: &str) -> Result<Endpoint, String> {
        let (name, _, dev) = endpoints(flow)?.into_iter().find(|e| p.matches(wanted, &e.0)).ok_or(missing)?;
        let vol: IAudioEndpointVolume = unsafe { dev.Activate(CLSCTX_ALL, None) }.map_err(|e| e.to_string())?;
        Ok(Endpoint { vol, name })
    }

    /// Is the endpoint muted in Windows?
    pub fn muted(&self) -> Result<bool, String> {
        unsafe { self.vol.GetMute().map(|b| b.as_bool()).map_err(|e| e.to_string()) }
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

    /// Level in dB (the HS80 mic's range is -36..0 dB).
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
