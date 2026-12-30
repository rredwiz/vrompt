//! Microphone discovery and capture on macOS: supports choosing a specific CoreAudio input device
//! or following the system default input device, on an AudioQueue at 48 kHz mono float32.
use super::encode::{check, plain};
use super::{Moved, allowed};
use crate::sound::Track;
use objc2_audio_toolbox::*;
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::{CFRetained, CFString};
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Duration;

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

    /// `born`: sample 0, in 100 ns on the steady clock. `preferred`: optional CoreAudio device UID.
    pub fn device(track: Arc<Track>, born: i64, preferred: Option<String>) -> Source {
        let s = Source::default();
        let (stop, alive) = (s.stop.clone(), s.alive.clone());
        std::thread::spawn(move || {
            super::brisk_thread();
            let mut told = String::new();
            while !stop.load(Relaxed) {
                if let Err(e) = capture(&track, born, preferred.as_deref(), &stop, &alive) {
                    if e != told {
                        crate::settings::log(&format!("microphone: {e}"));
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

fn prop_string(id: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<String> {
    let mut a = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut s: *const CFString = null();
    let mut n = size_of::<*const CFString>() as u32;
    let r = unsafe {
        AudioObjectGetPropertyData(id, NonNull::from(&mut a), 0, null(), NonNull::from(&mut n), NonNull::from(&mut s).cast())
    };
    if r != 0 || s.is_null() {
        return None;
    }
    let s = unsafe { CFRetained::from_raw(NonNull::new(s.cast_mut())?) };
    Some(s.to_string())
}

fn has_input(id: AudioObjectID) -> bool {
    let mut a = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreamConfiguration,
        mScope: kAudioDevicePropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut n = 0u32;
    if unsafe { AudioObjectGetPropertyDataSize(id, NonNull::from(&mut a), 0, null(), NonNull::from(&mut n)) } != 0 || n == 0 {
        return false;
    }
    let mut buf = vec![0u8; n as usize];
    if unsafe { AudioObjectGetPropertyData(id, NonNull::from(&mut a), 0, null(), NonNull::from(&mut n), NonNull::new(buf.as_mut_ptr().cast()).unwrap()) } != 0 {
        return false;
    }
    let list = unsafe { &*(buf.as_ptr().cast::<AudioBufferList>()) };
    let count = list.mNumberBuffers as usize;
    if count == 0 {
        return false;
    }
    let buffers = unsafe { std::slice::from_raw_parts(list.mBuffers.as_ptr(), count) };
    buffers.iter().any(|b| b.mNumberChannels > 0)
}

/// The default input device ID in System Settings; 0 if there is none.
fn chosen() -> AudioObjectID {
    let (mut id, mut n) = (0u32, 4u32);
    let mut a = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDefaultInputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let r = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as u32,
            NonNull::from(&mut a),
            0,
            null(),
            NonNull::from(&mut n),
            NonNull::from(&mut id).cast(),
        )
    };
    if r == 0 { id } else { 0 }
}

/// Lists all available CoreAudio input devices (microphones).
pub fn microphones() -> Vec<MicInfo> {
    let default_id = chosen();
    let mut a = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut n = 0u32;
    if unsafe { AudioObjectGetPropertyDataSize(kAudioObjectSystemObject as u32, NonNull::from(&mut a), 0, null(), NonNull::from(&mut n)) } != 0 || n == 0 {
        return Vec::new();
    }
    let mut ids = vec![0u32; n as usize / size_of::<AudioObjectID>()];
    if unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as u32,
            NonNull::from(&mut a),
            0,
            null(),
            NonNull::from(&mut n),
            NonNull::new(ids.as_mut_ptr().cast()).unwrap(),
        )
    } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for id in ids {
        if !has_input(id) {
            continue;
        }
        let Some(uid) = prop_string(id, kAudioDevicePropertyDeviceUID) else { continue };
        let name = prop_string(id, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone());
        out.push(MicInfo { id: uid, name, default: id == default_id });
    }
    out
}

pub fn default_microphone_name() -> Option<String> {
    let id = chosen();
    (id != 0).then(|| prop_string(id, kAudioObjectPropertyName)).flatten()
}

struct Ear<'a> {
    track: &'a Track,
    born: i64,
    heard: AtomicI64,
}

unsafe extern "C-unwind" fn heard(
    ear: *mut c_void,
    queue: AudioQueueRef,
    b: AudioQueueBufferRef,
    at: NonNull<AudioTimeStamp>,
    _: u32,
    _: *const AudioStreamPacketDescription,
) {
    unsafe {
        let (ear, at, buffer) = (&*ear.cast::<Ear>(), at.as_ref(), &*b);
        let v = std::slice::from_raw_parts(buffer.mAudioData.as_ptr().cast::<f32>(), buffer.mAudioDataByteSize as usize / 4);
        let place = if at.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
            (steady(at.mHostTime) - ear.born) * 48 / 10_000
        } else {
            ear.track.written()
        };
        ear.track.put(place, &v.iter().map(|&v| [v; 2]).collect::<Vec<_>>());
        ear.heard.store(super::now(), Relaxed);
        AudioQueueEnqueueBuffer(queue, b, 0, null());
    }
}

/// The processor's own ticks in 100 ns.
fn steady(ticks: u64) -> i64 {
    (unsafe { AudioConvertHostTimeToNanos(ticks) } / 100) as i64
}

struct Queue(Moved<AudioQueueRef>);
impl Drop for Queue {
    fn drop(&mut self) {
        unsafe { AudioQueueDispose(self.0.0, true) };
    }
}

fn capture(track: &Track, born: i64, preferred: Option<&str>, stop: &AtomicBool, alive: &AtomicBool) -> Result<(), String> {
    if !allowed::ask_microphone() {
        return Err("not allowed".into());
    }
    let mics = microphones();
    let target = preferred.and_then(|uid| mics.iter().find(|m| m.id == uid).cloned());
    let follow_default = target.is_none();
    let mine = chosen();
    if follow_default && mine == 0 {
        return Err("there is none".into());
    }
    let active_uid = target.as_ref().map(|m| m.id.clone()).or_else(|| prop_string(mine, kAudioDevicePropertyDeviceUID));
    let active_name = target
        .as_ref()
        .map(|m| m.name.clone())
        .or_else(|| prop_string(mine, kAudioObjectPropertyName))
        .unwrap_or_else(|| "System default".into());
    crate::settings::log(&format!(
        "microphone: using \"{active_name}\" ({})",
        if target.is_some() { "selected" } else { "system default" }
    ));

    let ear = Ear { track, born, heard: AtomicI64::new(super::now()) };
    unsafe {
        let (mut form, mut q) = (plain(1), null_mut());
        check(
            AudioQueueNewInput(
                NonNull::from(&mut form),
                Some(heard),
                (&raw const ear).cast_mut().cast(),
                None,
                None,
                0,
                NonNull::from(&mut q),
            ),
            "open",
        )?;
        let q = Queue(Moved(q)); // ends before `ear` does
        if let Some(uid) = &active_uid {
            let cf = CFString::from_str(uid);
            let mut ptr: *const CFString = CFRetained::as_ptr(&cf).as_ptr();
            let _ = AudioQueueSetProperty(
                q.0.0,
                kAudioQueueProperty_CurrentDevice,
                NonNull::from(&mut ptr).cast(),
                size_of::<*const CFString>() as u32,
            );
        }
        for _ in 0..6 {
            let mut b = null_mut();
            check(AudioQueueAllocateBuffer(q.0.0, 960 * 4, NonNull::from(&mut b)), "buffer")?;
            check(AudioQueueEnqueueBuffer(q.0.0, b, 0, null()), "buffer")?;
        }
        check(AudioQueueStart(q.0.0, null()), "start")?;
        alive.store(true, Relaxed);
        let mut n = 0;
        while !stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
            n += 1;
            if n % 75 == 0 && follow_default && chosen() != mine {
                break;
            }
            if super::now() - ear.heard.load(Relaxed) > 20_000_000 {
                return Err("it went quiet".into());
            }
        }
    }
    Ok(())
}
