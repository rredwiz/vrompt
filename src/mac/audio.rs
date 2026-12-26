//! The microphone: the one chosen in the system settings, on an audio queue. (What the computer plays comes with the picture.)
use super::encode::{check, plain};
use super::{Moved, allowed};
use crate::sound::Track;
use objc2_audio_toolbox::*;
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Duration;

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
    pub fn device(track: Arc<Track>, born: i64) -> Source {
        let s = Source::default();
        let (stop, alive) = (s.stop.clone(), s.alive.clone());
        std::thread::spawn(move || {
            super::brisk_thread();
            let mut told = String::new();
            while !stop.load(Relaxed) {
                if let Err(e) = capture(&track, born, &stop, &alive) {
                    // Once is enough; without a microphone this comes round twice a second.
                    if e != told { crate::settings::log(&format!("microphone: {e}")); told = e }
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

/// The microphone of the system settings; 0 if there is none.
fn chosen() -> AudioObjectID {
    let (mut id, mut n) = (0u32, 4u32);
    let mut a = AudioObjectPropertyAddress { mSelector: kAudioHardwarePropertyDefaultInputDevice, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain };
    let r = unsafe { AudioObjectGetPropertyData(kAudioObjectSystemObject as u32, NonNull::from(&mut a), 0, null(), NonNull::from(&mut n), NonNull::from(&mut id).cast()) };
    if r == 0 { id } else { 0 }
}

struct Ear<'a> { track: &'a Track, born: i64, heard: AtomicI64 }

unsafe extern "C-unwind" fn heard(ear: *mut c_void, queue: AudioQueueRef, b: AudioQueueBufferRef, at: NonNull<AudioTimeStamp>, _: u32, _: *const AudioStreamPacketDescription) {
    unsafe {
        let (ear, at, buffer) = (&*ear.cast::<Ear>(), at.as_ref(), &*b);
        let v = std::slice::from_raw_parts(buffer.mAudioData.as_ptr().cast::<f32>(), buffer.mAudioDataByteSize as usize / 4);
        let place = if at.mFlags.contains(AudioTimeStampFlags::HostTimeValid) { (steady(at.mHostTime) - ear.born) * 48 / 10_000 } else { ear.track.written() };
        ear.track.put(place, &v.iter().map(|&v| [v; 2]).collect::<Vec<_>>());
        ear.heard.store(super::now(), Relaxed);
        AudioQueueEnqueueBuffer(queue, b, 0, null());
    }
}

/// The processor's own ticks in 100 ns.
fn steady(ticks: u64) -> i64 { (unsafe { AudioConvertHostTimeToNanos(ticks) } / 100) as i64 }

struct Queue(Moved<AudioQueueRef>);
impl Drop for Queue {
    fn drop(&mut self) { unsafe { AudioQueueDispose(self.0.0, true) }; }
}

fn capture(track: &Track, born: i64, stop: &AtomicBool, alive: &AtomicBool) -> Result<(), String> {
    // Without this the system would hand out silence.
    if !allowed::ask_microphone() { return Err("not allowed".into()) }
    let mine = chosen();
    if mine == 0 { return Err("there is none".into()) }
    let ear = Ear { track, born, heard: AtomicI64::new(super::now()) };
    unsafe {
        let (mut form, mut q) = (plain(1), null_mut());
        check(AudioQueueNewInput(NonNull::from(&mut form), Some(heard), (&raw const ear).cast_mut().cast(), None, None, 0, NonNull::from(&mut q)), "open")?;
        let q = Queue(Moved(q)); // ends before `ear` does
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
            if n % 75 == 0 && chosen() != mine { break } // another device is the default now
            if super::now() - ear.heard.load(Relaxed) > 20_000_000 { return Err("it went quiet".into()) }
        }
    }
    Ok(())
}
