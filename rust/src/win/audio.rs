//! One WASAPI device in shared mode: the default microphone, or what the computer plays.
use crate::sound::Track;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
use windows::core::{Result, w};

#[derive(Clone, Default)]
pub struct Source {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

impl Drop for Source {
    fn drop(&mut self) { self.stop.store(true, Relaxed) }
}

impl Source {
    pub fn alive(&self) -> bool { self.alive.load(Relaxed) }

    /// `born`: sample 0, in 100 ns on the steady clock.
    pub fn device(track: Arc<Track>, born: i64, speakers: bool) -> Source {
        let s = Source::default();
        let (stop, alive) = (s.stop.clone(), s.alive.clone());
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = AvSetMmThreadCharacteristicsW(w!("Audio"), &mut 0);
            let mut told = String::new();
            while !stop.load(Relaxed) {
                if let Err(e) = capture(&track, born, speakers, &stop, &alive) {
                    // Once is enough; without a microphone this comes round twice a second.
                    let e = format!("{}: {e}", if speakers { "computer sound" } else { "microphone" });
                    if e != told { crate::settings::log(&e); told = e }
                }
                alive.store(false, Relaxed);
                // The device went away or changed: look again now and then.
                for _ in 0..10 { if !stop.load(Relaxed) { std::thread::sleep(Duration::from_millis(50)) } }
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
                    let v: Vec<[f32; 2]> = (at..at + 480).map(|i| [voice.get(i).map_or(0.0005, |&v| v as f32 / 32768.0); 2]).collect();
                    track.put(at as i64, &v);
                    at += 480;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        s
    }
}

unsafe fn capture(track: &Track, born: i64, speakers: bool, stop: &AtomicBool, alive: &AtomicBool) -> Result<()> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let find = || all.GetDefaultAudioEndpoint(if speakers { eRender } else { eCapture }, eConsole);
        let id = |d: &IMMDevice| -> Result<String> {
            let p = d.GetId()?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0.cast()));
            Ok(s)
        };
        let device = find()?;
        let mine = id(&device)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let f = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        // Windows itself turns whatever the device has into 48 kHz stereo.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | if speakers { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &f, None)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        alive.store(true, Relaxed);
        let mut check = Instant::now();
        while !stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            while cap.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut fl, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
                cap.GetBuffer(&mut data, &mut n, &mut fl, None, Some(&mut qpc))?;
                if n == 0 { break }
                let at = if fl & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 { track.written() } else { (qpc as i64 - born) * 48 / 10_000 };
                if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    track.put(at, &vec![[0.0; 2]; n as usize]);
                } else {
                    track.put(at, std::slice::from_raw_parts(data.cast(), n as usize));
                }
                cap.ReleaseBuffer(n)?;
            }
            if check.elapsed() > Duration::from_millis(1500) {
                check = Instant::now();
                if let Ok(d) = find() && id(&d)? != mine { break } // another device is the default now
            }
        }
        client.Stop()
    }
}
