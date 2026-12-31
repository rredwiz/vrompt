//! Pictures and sound into the mp4, through Apple's own encoders: the chip's for the picture, the system's AAC for the sound.
use super::Moved;
use crate::mp4::{Codec, VIDEO, Writer, measured};
use crate::settings::log;
use block2::RcBlock;
use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::*;
use objc2_core_media::*;
use objc2_core_video::*;
use objc2_video_toolbox::*;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

pub type File = Arc<Mutex<Option<Writer>>>;
type R<T> = Result<T, String>;

pub fn check(status: i32, what: &str) -> R<()> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: {status}")) }
}

pub fn dict(pairs: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary> {
    let (k, v): (Vec<&CFString>, Vec<&CFType>) = pairs.iter().copied().unzip();
    let d = CFDictionary::<CFString, CFType>::from_slices(&k, &v);
    unsafe { CFRetained::cast_unchecked(d) }
}

/// What a picture on the graphics card looks like: blue, green, red, unused.
pub fn looks(w: usize, h: usize) -> CFRetained<CFDictionary> {
    unsafe {
        dict(&[
            (kCVPixelBufferPixelFormatTypeKey, &CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32)),
            (kCVPixelBufferWidthKey, &CFNumber::new_i32(w as i32)),
            (kCVPixelBufferHeightKey, &CFNumber::new_i32(h as i32)),
            (kCVPixelBufferIOSurfacePropertiesKey, &dict(&[])),
        ])
    }
}

/// Encoded but not yet given back. More than this, and the next picture is left out.
const BEHIND: u32 = 6;

pub struct Pictures {
    session: CFRetained<VTCompressionSession>,
    pool: CFRetained<CVPixelBufferPool>,
    scaler: CFRetained<VTPixelTransferSession>,
    file: File,
    waiting: Arc<AtomicU32>,
    pub name: &'static str,
    pub codec: Codec,
}

impl Drop for Pictures {
    fn drop(&mut self) {
        unsafe {
            self.session.invalidate();
            self.scaler.invalidate();
        }
    }
}

impl Pictures {
    pub fn open(file: File, w: usize, h: usize, fps: u32, codec: Codec) -> R<Pictures> {
        unsafe {
            let hevc = codec == Codec::Hevc;
            let (yes, no) = (CFBoolean::new(true), CFBoolean::new(false));
            let want = dict(&[(kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder, yes)]);
            let mut s = null_mut();
            check(VTCompressionSession::create(None, w as i32, h as i32, if hevc { kCMVideoCodecType_HEVC } else { kCMVideoCodecType_H264 }, Some(&want), Some(&looks(w, h)), None, None, null_mut(), NonNull::from(&mut s)), "encoder")?;
            let session = CFRetained::from_raw(NonNull::new(s).ok_or("no encoder")?);
            let set = |k: &CFString, v: &CFType| VTSessionSetProperty(&session, k, Some(v)) == 0;
            // The same sharpness all the time, as many bytes as that takes. Nearly nothing for a quiet screen.
            let quality = std::env::var("VROMPT_QUALITY").ok().and_then(|q| q.parse().ok()).unwrap_or(0.4);
            if !set(kVTCompressionPropertyKey_Quality, &CFNumber::new_f64(quality)) {
                log("encoder: no even quality, a fixed rate instead");
                set(kVTCompressionPropertyKey_AverageBitRate, &CFNumber::new_i32(2_500_000));
            }
            set(kVTCompressionPropertyKey_RealTime, yes);
            set(kVTCompressionPropertyKey_ProfileLevel, if hevc { kVTProfileLevel_HEVC_Main_AutoLevel } else { kVTProfileLevel_H264_High_AutoLevel });
            set(kVTCompressionPropertyKey_AllowFrameReordering, no);
            set(kVTCompressionPropertyKey_ExpectedFrameRate, &CFNumber::new_i32(fps as i32));
            set(kVTCompressionPropertyKey_MaxKeyFrameInterval, &CFNumber::new_i32(fps as i32 * 60)); // full pictures come by time, see `add`
            set(kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
            set(kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
            set(kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);
            check(session.prepare_to_encode_frames(), "encoder")?;
            let mut hard: *const CFBoolean = null();
            VTSessionCopyProperty(&session, kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, None, (&raw mut hard).cast());
            let hard = NonNull::new(hard.cast_mut()).is_some_and(|b| CFRetained::from_raw(b).as_bool());
            let pool = session.pixel_buffer_pool().ok_or("the encoder has no pictures")?;

            let mut t = null_mut();
            check(VTPixelTransferSession::create(None, NonNull::from(&mut t)), "scaler")?;
            let scaler = CFRetained::from_raw(NonNull::new(t).ok_or("no scaler")?);
            // A window may change its size: it is fitted into the picture as it was at the start.
            VTSessionSetProperty(&scaler, kVTPixelTransferPropertyKey_ScalingMode, Some(kVTScalingMode_Letterbox));
            VTSessionSetProperty(&scaler, kVTPixelTransferPropertyKey_RealTime, Some(yes));
            Ok(Pictures { session, pool, scaler, file, waiting: Arc::default(), name: if hard { "Apple hardware" } else { "Apple software" }, codec })
        }
    }

    /// `from` in the size of the video, to draw on; none if the encoder is that far behind.
    pub fn fitted(&self, from: &CVPixelBuffer) -> R<Option<CFRetained<CVPixelBuffer>>> {
        if self.waiting.load(SeqCst) >= BEHIND { return Ok(None) }
        unsafe {
            let mut p = null_mut();
            check(CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut p)), "picture")?;
            let to = CFRetained::from_raw(NonNull::new(p).ok_or("no picture")?);
            check(self.scaler.transfer_image(from, &to), "scaler")?;
            Ok(Some(to))
        }
    }

    /// `at` in 100 ns.
    pub fn add(&self, picture: &CVPixelBuffer, at: i64, full: bool) -> R<()> {
        unsafe {
            let force = full.then(|| dict(&[(kVTEncodeFrameOptionKey_ForceKeyFrame, CFBoolean::new(true))]));
            let (file, waiting, codec) = (self.file.clone(), self.waiting.clone(), self.codec);
            let done = RcBlock::new(move |status: i32, _: VTEncodeInfoFlags, s: *mut CMSampleBuffer| {
                waiting.fetch_sub(1, SeqCst);
                let r = check(status, "encoder").and_then(|_| match s.as_ref() { Some(s) => write(s, codec, at, &file), None => Ok(()) });
                if let Err(e) = r { log(&e) }
            });
            self.waiting.fetch_add(1, SeqCst);
            let r = check(self.session.encode_frame_with_output_handler(picture, CMTime::new(at, 10_000_000), kCMTimeInvalid, force.as_deref(), null_mut(), RcBlock::as_ptr(&done)), "encoder");
            if r.is_err() { self.waiting.fetch_sub(1, SeqCst); }
            r
        }
    }

    /// Waits until everything is in the file.
    pub fn finish(self) {
        if let Err(e) = check(unsafe { self.session.complete_frames(kCMTimeInvalid) }, "encoder did not finish") { log(&e) }
    }
}

unsafe fn write(s: &CMSampleBuffer, codec: Codec, at: i64, file: &File) -> R<()> {
    unsafe {
        let b = s.data_buffer().ok_or("encoder: nothing in it")?;
        let mut data = vec![0u8; b.data_length()];
        check(b.copy_data_bytes(0, data.len(), NonNull::new(data.as_mut_ptr().cast()).unwrap()), "encoder")?;
        let mut us = measured(&data);
        // The setup stands beside the pictures, not in them.
        let form = s.format_description().ok_or("encoder: no setup")?;
        let mut setup: Vec<&[u8]> = Vec::new();
        loop {
            let (mut p, mut n, mut all) = (null(), 0, 0);
            let get = if codec == Codec::Hevc { CMVideoFormatDescriptionGetHEVCParameterSetAtIndex } else { CMVideoFormatDescriptionGetH264ParameterSetAtIndex };
            check(get(&form, setup.len(), &mut p, &mut n, &mut all, null_mut()), "encoder setup")?;
            setup.push(std::slice::from_raw_parts(p, n));
            if setup.len() >= all { break }
        }
        setup.append(&mut us);
        match &mut *file.lock().unwrap() {
            Some(f) => f.picture_units(((at * VIDEO as i64 + 5_000_000) / 10_000_000) as u64, &setup).map_err(|e| format!("file: {e}")),
            None => Ok(()),
        }
    }
}

/// The encoder needs a run-up of 2112 samples; without its first two frames sound and picture are together again.
const RUN_UP: u32 = 2;

/// Sound: 48 kHz stereo to AAC, 96 kbit a second.
pub struct Sounds { converter: Moved<AudioConverterRef>, file: File, skip: u32 }

struct Food<'a> { sound: &'a [[f32; 2]], last: bool }

/// "Later": there is no more sound now, but it is not the end.
const LATER: i32 = i32::from_be_bytes(*b"wait");

unsafe extern "C-unwind" fn feed(_: AudioConverterRef, n: NonNull<u32>, list: NonNull<AudioBufferList>, _: *mut *mut AudioStreamPacketDescription, food: *mut c_void) -> i32 {
    unsafe {
        let f = &mut *food.cast::<Food>();
        let some = f.sound.len().min(n.read() as usize);
        n.write(some as u32);
        if some == 0 { return if f.last { 0 } else { LATER } }
        let (now, rest) = f.sound.split_at(some);
        (*list.as_ptr()).mBuffers[0] = AudioBuffer { mNumberChannels: 2, mDataByteSize: some as u32 * 8, mData: now.as_ptr().cast_mut().cast() };
        f.sound = rest;
        0
    }
}

impl Drop for Sounds {
    fn drop(&mut self) { unsafe { AudioConverterDispose(self.converter.0) }; }
}

impl Sounds {
    pub fn open(file: File) -> R<Sounds> {
        unsafe {
            let mut from = plain(2);
            let mut to = AudioStreamBasicDescription { mSampleRate: 48_000.0, mFormatID: kAudioFormatMPEG4AAC, mFormatFlags: 0, mBytesPerPacket: 0, mFramesPerPacket: 1024, mBytesPerFrame: 0, mChannelsPerFrame: 2, mBitsPerChannel: 0, mReserved: 0 };
            let mut c: AudioConverterRef = null_mut();
            check(AudioConverterNew(NonNull::from(&mut from), NonNull::from(&mut to), NonNull::from(&mut c)), "sound encoder")?;
            let s = Sounds { converter: Moved(c), file, skip: RUN_UP };
            let mut rate = 96_000u32;
            check(AudioConverterSetProperty(c, kAudioConverterEncodeBitRate, 4, NonNull::from(&mut rate).cast()), "sound encoder")?;
            Ok(s)
        }
    }

    pub fn add(&mut self, sound: &[[f32; 2]]) -> R<()> {
        let soft: Vec<[f32; 2]> = sound.iter().map(|s| s.map(|v| crate::sound::soft16(v) as f32 / 32768.0)).collect();
        self.turn(Food { sound: &soft, last: false })
    }

    fn turn(&mut self, mut food: Food) -> R<()> {
        loop {
            let mut out = [0u8; 4096];
            let (mut n, mut d) = (1u32, AudioStreamPacketDescription { mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: 0 });
            let mut list = AudioBufferList { mNumberBuffers: 1, mBuffers: [AudioBuffer { mNumberChannels: 2, mDataByteSize: out.len() as u32, mData: out.as_mut_ptr().cast() }] };
            let r = unsafe { AudioConverterFillComplexBuffer(self.converter.0, Some(feed), (&raw mut food).cast(), NonNull::from(&mut n), NonNull::from(&mut list), &mut d) };
            if r != LATER { check(r, "sound encoder")? }
            if n == 0 { return Ok(()) }
            let frame = &out[d.mStartOffset as usize..][..d.mDataByteSize as usize];
            if self.skip > 0 { self.skip -= 1 } else if let Some(f) = &mut *self.file.lock().unwrap() { f.sound(frame) }
        }
    }

    pub fn finish(mut self) {
        if let Err(e) = self.turn(Food { sound: &[], last: true }) { log(&e) }
    }
}

/// 48 kHz in ordinary numbers, one channel after the other.
pub fn plain(channels: u32) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription { mSampleRate: 48_000.0, mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked, mBytesPerPacket: 4 * channels, mFramesPerPacket: 1, mBytesPerFrame: 4 * channels, mChannelsPerFrame: channels, mBitsPerChannel: 32, mReserved: 0 }
}
