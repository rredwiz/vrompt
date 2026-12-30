//! Where the picture comes from: ScreenCaptureKit, for one screen or for one window, or a made-up page for tests.
use super::encode::{check, looks};
use super::record::{Plan, State};
use super::{Moved, window};
use crate::settings::log;
use crate::sound::Track;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use objc2_core_foundation::{CFDictionary, CFRetained, CGRect};
use objc2_core_graphics::{CGWindowID, kCGColorSpaceSRGB};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::*;
use objc2_foundation::*;
use objc2_screen_capture_kit::*;
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

type R<T> = Result<T, String>;
pub type Picture = Moved<CFRetained<CVPixelBuffer>>;

pub fn size(p: &CVPixelBuffer) -> (usize, usize) { (CVPixelBufferGetWidth(p), CVPixelBufferGetHeight(p)) }

/// The bytes of a picture for as long as `f` runs, and how many there are in a line.
pub fn bytes<T>(p: &CVPixelBuffer, write: bool, f: impl FnOnce(*mut u8, usize) -> T) -> R<T> {
    let how = if write { CVPixelBufferLockFlags(0) } else { CVPixelBufferLockFlags::ReadOnly };
    unsafe {
        check(CVPixelBufferLockBaseAddress(p, how), "picture")?;
        let r = f(CVPixelBufferGetBaseAddress(p).cast(), CVPixelBufferGetBytesPerRow(p));
        CVPixelBufferUnlockBaseAddress(p, how);
        Ok(r)
    }
}

pub fn blank(w: usize, h: usize) -> R<Picture> {
    let mut p = null_mut();
    unsafe {
        check(CVPixelBufferCreate(None, w, h, kCVPixelFormatType_32BGRA, Some(&looks(w, h)), NonNull::from(&mut p)), "picture")?;
        Ok(Moved(CFRetained::from_raw(NonNull::new(p).ok_or("no picture")?)))
    }
}

/// What the stream leaves here for the picture thread.
#[derive(Default)]
struct Slot {
    newest: Mutex<Option<Picture>>,
    /// The window is this large now, in real pixels, and its last picture was that large.
    real: Mutex<Option<[(usize, usize); 2]>>,
    /// Why the stream ended by itself.
    ended: Mutex<Option<(isize, String)>>,
}

struct Ivars { slot: Arc<Slot>, track: Arc<Track>, born: i64 }

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "VromptEye"]
    #[ivars = Ivars]
    struct Taker;

    unsafe impl NSObjectProtocol for Taker {}

    unsafe impl SCStreamOutput for Taker {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn taken(&self, _: &SCStream, s: &CMSampleBuffer, kind: SCStreamOutputType) {
            unsafe { if kind == SCStreamOutputType::Audio { self.sound(s) } else if kind == SCStreamOutputType::Screen { self.picture(s) } }
        }
    }

    unsafe impl SCStreamDelegate for Taker {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stopped(&self, _: &SCStream, e: &NSError) {
            *self.ivars().slot.ended.lock().unwrap() = Some((e.code(), e.localizedDescription().to_string()));
        }
    }
);

impl Taker {
    fn new(i: Ivars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(i);
        unsafe { msg_send![super(this), init] }
    }

    unsafe fn picture(&self, s: &CMSampleBuffer) {
        unsafe {
            // Only a picture that differs is marked as complete; for a quiet screen there is just word that nothing changed.
            let Some(all) = s.sample_attachments_array(false) else { return };
            let all: &NSArray<NSDictionary<NSString, NSObject>> = &*(CFRetained::as_ptr(&all).as_ptr() as *const _);
            let Some(info) = all.firstObject() else { return };
            let number = |k: &NSString| info.objectForKey(k).and_then(|v| v.downcast::<NSNumber>().ok());
            if number(SCStreamFrameInfoStatus).is_none_or(|v| v.integerValue() != SCFrameStatus::Complete.0) { return }
            let Some(p) = s.image_buffer() else { return };
            if let (Some(place), Some(k), Some(scale)) = (info.objectForKey(SCStreamFrameInfoContentRect), number(SCStreamFrameInfoContentScale), number(SCStreamFrameInfoScaleFactor)) {
                let mut r = CGRect::ZERO;
                let d = Retained::as_ptr(&place).cast::<CFDictionary>();
                if objc2_core_graphics::CGRectMakeWithDictionaryRepresentation(Some(&*d), &mut r) && k.doubleValue() > 0.0 {
                    let real = |v: f64| (v / k.doubleValue() * scale.doubleValue()).round() as usize;
                    *self.ivars().slot.real.lock().unwrap() = Some([(real(r.size.width), real(r.size.height)), size(&p)]);
                }
            }
            *self.ivars().slot.newest.lock().unwrap() = Some(Moved(p));
        }
    }

    unsafe fn sound(&self, s: &CMSampleBuffer) {
        let i = self.ivars();
        unsafe { hear(s, &i.track, i.born) }
    }
}

/// What the computer plays: left and right one after the other, or both together.
unsafe fn hear(s: &CMSampleBuffer, track: &Track, born: i64) {
    #[repr(C)]
    struct Two { list: AudioBufferList, more: AudioBuffer }
    unsafe {
        let mut two: Two = std::mem::zeroed();
        let mut hold = null_mut();
        if s.audio_buffer_list_with_retained_block_buffer(null_mut(), &mut two.list, size_of::<Two>(), None, None, 0, &mut hold) != 0 { return }
        let _hold = NonNull::new(hold).map(|h| CFRetained::from_raw(h));
        let side = |b: &AudioBuffer| if b.mData.is_null() { &[][..] } else { std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) };
        let (l, both) = (&two.list.mBuffers[0], two.list.mNumberBuffers > 1);
        let v: Vec<[f32; 2]> = if both { side(l).iter().zip(side(&two.more)).map(|(&l, &r)| [l, r]).collect() }
            else if l.mNumberChannels == 2 { side(l).as_chunks().0.to_vec() } else { side(l).iter().map(|&m| [m; 2]).collect() };
        if let Some(t) = steady(s.presentation_time_stamp()) { track.put((t - born) * 48 / 10_000, &v) }
    }
}

fn steady(t: CMTime) -> Option<i64> {
    let (value, scale, flags) = (t.value, t.timescale, t.flags);
    (flags.contains(CMTimeFlags::Valid) && scale > 0).then(|| (value as i128 * 10_000_000 / scale as i128) as i64)
}

/// Runs one of the calls that answer later, and waits for the answer.
fn wait(what: &str, call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> R<()> {
    let (tx, rx) = mpsc::channel();
    let b = RcBlock::new(move |e: *mut NSError| { let _ = tx.send(unsafe { e.as_ref() }.map(|e| format!("{} ({})", e.localizedDescription(), e.code()))); });
    call(&b);
    match rx.recv_timeout(Duration::from_secs(6)) {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(format!("{what}: {e}")),
        Err(_) => Err(format!("{what}: no answer")),
    }
}

/// What there is to record. For the windows of this very program (tests) macOS needs no permission.
fn content(own: bool) -> R<Retained<SCShareableContent>> {
    let (tx, rx) = mpsc::channel();
    let b = RcBlock::new(move |c: *mut SCShareableContent, e: *mut NSError| {
        let _ = tx.send(unsafe { Retained::retain(c) }.map(Moved).ok_or_else(|| unsafe { e.as_ref() }.map_or("nothing".into(), |e| e.localizedDescription().to_string())));
    });
    unsafe {
        if own { SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&b) }
        else { SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, false, &b) }
    }
    rx.recv_timeout(Duration::from_secs(6)).map_err(|_| "the screen gave no answer".to_string())?.map(Moved::take)
}

/// How large that is in real pixels.
unsafe fn pixels(f: &SCContentFilter, window: Option<isize>) -> (usize, usize) {
    let (mut s, mut k) = unsafe { (f.contentRect().size, f.pointPixelScale() as f64) };
    if (s.width < 1.0 || k <= 0.0) && let Some(r) = window.and_then(window::bounds) {
        // For its own windows a program without the permission is not told.
        let d = window::screen_of(r);
        (s, k) = (r.size, window::pixels(d as u32).0 as f64 / window::screen(d).size.width);
    }
    let real = |v: f64| (v * k).round().max(2.0) as usize;
    (real(s.width), real(s.height))
}

pub struct Stream {
    stream: Retained<SCStream>,
    set: Retained<SCStreamConfiguration>,
    slot: Arc<Slot>,
    size: (usize, usize),
    asked: i64,
    _queue: DispatchRetained<DispatchQueue>,
    _taker: Retained<Taker>,
}

impl Drop for Stream {
    fn drop(&mut self) { unsafe { self.stream.stopCaptureWithCompletionHandler(None) } }
}

impl Stream {
    fn open(plan: &Plan, track: &Arc<Track>, born: i64) -> R<Stream> {
        unsafe {
            let all = content(plan.own)?;
            let filter = match plan.window {
                // Never anything but this one window.
                Some(id) => {
                    let w = all.windows().iter().find(|w| w.windowID() == id as CGWindowID).ok_or("the window is gone")?;
                    SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &w)
                }
                None => {
                    let d = all.displays().iter().find(|d| d.displayID() == plan.monitor as u32).ok_or("the screen is gone")?;
                    // The pill and the drawing sheet belong to this process: all of it stays out of the picture.
                    let me: Vec<_> = all.applications().iter().filter(|a| a.processID() == std::process::id() as i32).collect();
                    if me.is_empty() { log("pill: could not leave it out of the picture") }
                    SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(SCContentFilter::alloc(), &d, &NSArray::from_retained_slice(&me), &NSArray::new())
                }
            };
            let size = pixels(&filter, plan.window);
            let set = SCStreamConfiguration::new();
            set.setWidth(size.0);
            set.setHeight(size.1);
            set.setPixelFormat(kCVPixelFormatType_32BGRA);
            set.setColorSpaceName(kCGColorSpaceSRGB);
            set.setMinimumFrameInterval(CMTime::new(1, plan.fps as i32));
            set.setQueueDepth(6);
            set.setShowsCursor(true);
            set.setScalesToFit(true);
            set.setIgnoreShadowsSingleWindow(true);
            set.setShouldBeOpaque(true);
            set.setCapturesAudio(plan.computer_sound);
            set.setSampleRate(48_000);
            set.setChannelCount(2);
            set.setExcludesCurrentProcessAudio(true);

            let slot = Arc::new(Slot::default());
            let taker = Taker::new(Ivars { slot: slot.clone(), track: track.clone(), born });
            let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &set, Some(ProtocolObject::from_ref(&*taker)));
            let queue = DispatchQueue::new("vrompt.eye", None);
            for kind in [SCStreamOutputType::Screen, SCStreamOutputType::Audio] {
                if kind == SCStreamOutputType::Audio && !plan.computer_sound { continue }
                stream.addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*taker), kind, Some(&queue)).map_err(|e| e.localizedDescription().to_string())?;
            }
            wait("the screen did not start", |b| stream.startCaptureWithCompletionHandler(Some(b)))?;
            Ok(Stream { stream, set, slot, size, asked: 0, _queue: queue, _taker: taker })
        }
    }

    /// The window grew or shrank: from now on the pictures have its new size.
    fn follow(&mut self) {
        let Some([real, came]) = self.slot.real.lock().unwrap().take() else { return };
        if real == came || real.0 < 2 || real.1 < 2 { return }
        // Asked already; but a request that came too early is forgotten, so once more after a while.
        if real == self.size && super::now() - self.asked < 3_000_000 { return }
        (self.size, self.asked) = (real, super::now());
        unsafe {
            self.set.setWidth(real.0);
            self.set.setHeight(real.1);
            self.stream.updateConfiguration_completionHandler(&self.set, None);
        }
    }
}

pub enum Eye {
    Live { stream: Option<Stream>, looked: i64, track: Arc<Track>, born: i64 },
    Made { page: super::paint::Page, step: i64 },
}

impl Eye {
    pub fn open(plan: &Plan, track: Arc<Track>, born: i64) -> R<Eye> {
        if plan.made { return Ok(Eye::Made { page: super::paint::Page::new(plan.monitor as u32), step: -1 }) }
        let s = Stream::open(plan, &track, born)?;
        Ok(Eye::Live { stream: Some(s), looked: 0, track, born })
    }

    /// How large the picture is, before there is one.
    pub fn size(&self) -> (usize, usize) {
        match self { Eye::Live { stream, .. } => stream.as_ref().map_or((2, 2), |s| s.size), Eye::Made { page, .. } => page.size() }
    }

    /// The newest picture, if there is one that was not seen yet.
    pub fn look(&mut self, plan: &Plan, state: &State, at: i64) -> R<Option<Picture>> {
        match self {
            Eye::Live { stream, looked, track, born } => {
                let now = super::now();
                if let Some(s) = stream {
                    let ended = s.slot.ended.lock().unwrap().take();
                    if let Some((code, why)) = ended {
                        log(&format!("the picture stopped: {why} ({code})"));
                        if code == SCStreamErrorCode::UserStopped.0 || code == SCStreamErrorCode::UserDeclined.0 { return Err(why) }
                        *looked = now;
                        *stream = None;
                        if plan.window.is_some() { state.window_gone.store(true, SeqCst) }
                        return Ok(None);
                    }
                    if plan.window.is_some() { s.follow() }
                    let p = s.slot.newest.lock().unwrap().take();
                    if p.is_some() { return Ok(p) }
                }
                if now - *looked < 10_000_000 { return Ok(None) }
                *looked = now;
                match plan.window {
                    Some(w) => if window::owner(w).is_none() { state.window_gone.store(true, SeqCst) },
                    // The screen was asleep, locked or unplugged: open it again as soon as that works.
                    None => if stream.is_none() && let Ok(s) = Stream::open(plan, track, *born) { *stream = Some(s) },
                }
                Ok(None)
            }
            Eye::Made { page, step } => {
                // A page of code that scrolls for three seconds, stands still for three, and so on.
                let ms = at / 10_000;
                let now = ms / 6000 * 90 + (ms % 6000).min(3000) * 30 / 1000;
                if now == *step { return Ok(None) }
                *step = now;
                page.picture(now).map(Some)
            }
        }
    }
}

/// Tests: one of our own windows as it looks on the screen, into a jpg.
pub fn portrait(id: isize, file: std::path::PathBuf) {
    std::thread::spawn(move || {
        let plan = Plan { file: file.clone(), monitor: 0, window: Some(id), computer_sound: false, microphone: None, codec: crate::mp4::Codec::H264, fps: 30, voice: None, own: true, made: false };
        let r = Stream::open(&plan, &Arc::default(), 0).and_then(|s| {
            std::thread::sleep(Duration::from_millis(400));
            let p = s.slot.newest.lock().unwrap().take().ok_or("no picture")?;
            crate::still::save(&super::record::image(&p.0)?, &file)
        });
        if let Err(e) = r { log(&format!("portrait: {e}")) }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_audio_types::*;
    use objc2_core_media::*;

    /// A packet as ScreenCaptureKit delivers it: all of the left side, then all of the right one.
    #[test]
    fn computer_sound_lands_on_both_sides_at_its_time() {
        let v: Vec<f32> = [0.25; 480].into_iter().chain([-0.5; 480]).collect();
        let form = AudioStreamBasicDescription { mSampleRate: 48_000.0, mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | kAudioFormatFlagIsNonInterleaved, mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0 };
        let track = Track::default();
        unsafe {
            let (mut b, mut d, mut s) = (null_mut(), std::ptr::null(), null_mut());
            assert_eq!(CMBlockBuffer::create_with_memory_block(None, null_mut(), v.len() * 4, None, std::ptr::null(), 0, v.len() * 4, 1, NonNull::from(&mut b)), 0);
            let b = CFRetained::from_raw(NonNull::new(b).unwrap());
            assert_eq!(CMBlockBuffer::replace_data_bytes(NonNull::from(&v[0]).cast(), &b, 0, v.len() * 4), 0);
            assert_eq!(CMAudioFormatDescriptionCreate(None, NonNull::from(&form), 0, std::ptr::null(), 0, std::ptr::null(), None, NonNull::from(&mut d)), 0);
            let d = CFRetained::from_raw(NonNull::new(d.cast_mut()).unwrap());
            // One second after the start.
            assert_eq!(CMAudioSampleBufferCreateReadyWithPacketDescriptions(None, &b, &d, 480, CMTime::new(3_000_000_000, 1_000_000_000), std::ptr::null(), NonNull::from(&mut s)), 0);
            hear(&CFRetained::from_raw(NonNull::new(s).unwrap()), &track, 20_000_000);
        }
        let mut m = [[0.0; 2]; 482];
        track.add(47_999, &mut m);
        assert_eq!((m[0], m[1], m[480], m[481]), ([0.0; 2], [0.25, -0.5], [0.25, -0.5], [0.0; 2]));
    }
}
