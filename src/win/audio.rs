//! WASAPI device discovery and capture on Windows: supports choosing a specific microphone
//! or following the default capture device, handles single-channel XLR/interface mics cleanly
//! (no -6 dB halving and centered in both ears), and captures loopback computer sound.
use crate::sound::Track;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
use windows::core::{HSTRING, Result, w};

#[derive(Clone, Debug, PartialEq)]
pub struct MicInfo {
    pub id: String,
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Default)]
pub struct Source {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

impl Source {
    pub fn alive(&self) -> bool {
        self.alive.load(Relaxed)
    }

    /// `born`: sample 0, in 100 ns on the steady clock. `preferred`: optional WASAPI device ID (only for microphone).
    pub fn device(track: Arc<Track>, born: i64, speakers: bool, preferred: Option<String>) -> Source {
        let s = Source::default();
        let (stop, alive) = (s.stop.clone(), s.alive.clone());
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = AvSetMmThreadCharacteristicsW(w!("Audio"), &mut 0);
            let mut told = String::new();
            while !stop.load(Relaxed) {
                if let Err(e) = capture(&track, born, speakers, preferred.as_deref(), &stop, &alive) {
                    let e = format!("{}: {e}", if speakers { "computer sound" } else { "microphone" });
                    if e != told {
                        crate::settings::log(&e);
                        told = e;
                    }
                }
                alive.store(false, Relaxed);
                for _ in 0..10 {
                    if !stop.load(Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });
        s
    }

    /// Tests: a 48 kHz wav in real time as if it were the microphone.
    pub fn wav(track: Arc<Track>, born: i64, voice: Vec<i16>) -> Source {
        let s = Source::default();
        s.alive.store(true, Relaxed);
        let stop = s.stop.clone();
        std::thread::spawn(move || {
            let mut at = 0usize;
            while !stop.load(Relaxed) {
                let now = (super::now() - born) * 48 / 10_000;
                while at as i64 + 480 <= now {
                    let v: Vec<[f32; 2]> = (at..at + 480)
                        .map(|i| [voice.get(i).map_or(0.0005, |&v| v as f32 / 32768.0); 2])
                        .collect();
                    track.put(at as i64, &v);
                    at += 480;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        s
    }
}

unsafe fn device_id(d: &IMMDevice) -> Result<String> {
    unsafe {
        let p = d.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(s)
    }
}

unsafe fn device_name(d: &IMMDevice) -> String {
    unsafe {
        let Ok(store) = d.OpenPropertyStore(STGM_READ) else { return String::new() };
        let Ok(mut val) = store.GetValue(&PKEY_Device_FriendlyName) else { return String::new() };
        let s = val.to_string();
        let _ = PropVariantClear(&mut val);
        s
    }
}

/// Lists all active Windows capture (microphone) endpoints.
pub fn microphones() -> Vec<MicInfo> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(all): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return Vec::new();
        };
        let default_id = all.GetDefaultAudioEndpoint(eCapture, eConsole).ok().and_then(|d| device_id(&d).ok());
        let Ok(list) = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else { return Vec::new() };
        let count = list.GetCount().unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            let Ok(d) = list.Item(i) else { continue };
            let Ok(id) = device_id(&d) else { continue };
            let name = device_name(&d);
            let name = if name.is_empty() { id.clone() } else { name };
            let default = default_id.as_deref() == Some(id.as_str());
            out.push(MicInfo { id, name, default });
        }
        out
    }
}

pub fn default_microphone_name() -> Option<String> {
    microphones().into_iter().find(|m| m.default).map(|m| m.name)
}

/// Converts a microphone stereo packet into centered `[m, m]` samples while protecting single-channel
/// audio interfaces (e.g., XLR mic on Left with silent Right) from -6 dB halving.
fn center_mic(raw: &[[f32; 2]], rms_l: &mut f32, rms_r: &mut f32) -> Vec<[f32; 2]> {
    let mut sum_l = 0.0f32;
    let mut sum_r = 0.0f32;
    for s in raw {
        sum_l += s[0] * s[0];
        sum_r += s[1] * s[1];
    }
    let n = raw.len().max(1) as f32;
    let cur_l = (sum_l / n).sqrt();
    let cur_r = (sum_r / n).sqrt();
    // Exponential smoothing so a brief transient doesn't flip modes, while steady voice locks right on.
    if cur_l > 0.002 || cur_r > 0.002 {
        *rms_l = *rms_l * 0.85 + cur_l * 0.15;
        *rms_r = *rms_r * 0.85 + cur_r * 0.15;
    }
    let left_only = *rms_l > 0.003 && *rms_l > *rms_r * 5.0;
    let right_only = *rms_r > 0.003 && *rms_r > *rms_l * 5.0;
    raw.iter()
        .map(|s| {
            let m = if left_only {
                s[0]
            } else if right_only {
                s[1]
            } else {
                (s[0] + s[1]) * 0.5
            };
            [m, m]
        })
        .collect()
}

unsafe fn capture(track: &Track, born: i64, speakers: bool, preferred: Option<&str>, stop: &AtomicBool, alive: &AtomicBool) -> Result<()> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let find_default = || all.GetDefaultAudioEndpoint(if speakers { eRender } else { eCapture }, eConsole);
        let (device, follow_default) = if !speakers
            && let Some(want) = preferred
            && let Ok(d) = all.GetDevice(&HSTRING::from(want))
            && d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE)
        {
            (d, false)
        } else {
            (find_default()?, true)
        };
        let mine = device_id(&device)?;
        if !speakers {
            let name = device_name(&device);
            crate::settings::log(&format!(
                "microphone: using \"{}\" ({})",
                if name.is_empty() { &mine } else { &name },
                if follow_default { "system default" } else { "selected" }
            ));
        }
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let f = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 384_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // Windows itself turns whatever the device has into 48 kHz float32 stereo.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | if speakers { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &f, None)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        alive.store(true, Relaxed);
        let mut check = Instant::now();
        let (mut rms_l, mut rms_r) = (0.0f32, 0.0f32);
        while !stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            while cap.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut fl, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
                cap.GetBuffer(&mut data, &mut n, &mut fl, None, Some(&mut qpc))?;
                if n == 0 {
                    break;
                }
                let at = if fl & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                    track.written()
                } else {
                    (qpc as i64 - born) * 48 / 10_000
                };
                if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    track.put(at, &vec![[0.0; 2]; n as usize]);
                } else {
                    let raw: &[[f32; 2]] = std::slice::from_raw_parts(data.cast(), n as usize);
                    if speakers {
                        track.put(at, raw);
                    } else {
                        let centered = center_mic(raw, &mut rms_l, &mut rms_r);
                        track.put(at, &centered);
                    }
                }
                cap.ReleaseBuffer(n)?;
            }
            if follow_default && check.elapsed() > Duration::from_millis(1500) {
                check = Instant::now();
                if let Ok(d) = find_default() && device_id(&d)? != mine {
                    break;
                }
            }
        }
        client.Stop()
    }
}
