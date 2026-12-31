//! One recording. The picture comes from the screen or from one window and stays on the graphics chip on its way into the encoder.
//! A picture that did not change is not sent again: the last one simply stays, which costs neither work nor bytes.
use super::audio::Source;
use super::encode::{File, Pictures, Sounds};
use super::eye::{Eye, Picture, blank, bytes, size};
use super::now;
use super::paint::Stamp;
use crate::mp4::{Codec, Writer};
use crate::settings::log;
use crate::sound::{self, Thinner, Track};
use crate::still::{Image, Keeper};
use crate::time::Clock;
use objc2_core_video::CVPixelBuffer;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

type R<T> = Result<T, String>;

pub struct Plan {
    pub file: PathBuf,
    pub monitor: isize,
    /// Only this window.
    pub window: Option<isize>,
    pub computer_sound: bool,
    pub microphone: Option<String>,
    pub codec: Codec,
    pub fps: u32,
    /// Tests: this instead of the microphone.
    pub voice: Option<Vec<i16>>,
    /// Tests: that window is one of this very program.
    pub own: bool,
    /// Tests: a made-up picture, the screen is never opened.
    pub made: bool,
}

pub enum Want {
    /// Into this file.
    Still(PathBuf),
    /// The bare picture, for drawing on it.
    Raw(mpsc::Sender<Image>),
}

#[derive(Default)]
pub struct State {
    pub frames: AtomicU32,
    pub late: AtomicU32,
    /// 1000 is full.
    pub level: AtomicU32,
    pub loudest: AtomicU32,
    pub encoder: Mutex<String>,
    pub failure: Mutex<Option<String>>,
    pub window_gone: AtomicBool,
    /// Counts the pictures that differed, so a still is only taken when there is something new.
    pub changes: AtomicU32,
    wants: Mutex<Vec<Want>>,
    /// While this is set it is the picture, whatever the screen shows.
    frozen: Mutex<(Option<Arc<Image>>, bool)>,
    begun: (Mutex<bool>, Condvar),
    stop_at: AtomicI64,
}

impl State {
    fn begin(&self) {
        *self.begun.0.lock().unwrap() = true;
        self.begun.1.notify_all();
    }
    fn fail(&self, what: &str, e: impl std::fmt::Display) {
        log(&format!("{what}: {e}"));
        self.failure.lock().unwrap().get_or_insert(format!("{what}: {e}"));
        self.stop_at.fetch_min(now(), SeqCst);
        self.begin();
    }
}

pub struct Recorder {
    pub state: Arc<State>,
    pub clock: Arc<Clock>,
    mic: Source,
    video: Option<std::thread::JoinHandle<()>>,
    sound: Option<std::thread::JoinHandle<()>>,
    file: File,
}

impl Recorder {
    /// `hear` gets the voice, 16 kHz mono float32.
    pub fn start(plan: Plan, hear: impl Fn(Vec<f32>) + Send + 'static) -> R<Recorder> {
        // The clock begins with the key: what is said while the encoder opens belongs to the recording too.
        let born = now();
        let state = Arc::new(State { stop_at: AtomicI64::new(i64::MAX), ..Default::default() });
        let clock = Arc::new(Clock::new(born));
        let (mic_track, computer_track) = (Arc::new(Track::default()), Arc::new(Track::default()));
        // Microphone first, so that the first word is not lost.
        let mic = match &plan.voice {
            Some(v) => Source::wav(mic_track.clone(), born, v.clone()),
            None => Source::device(mic_track.clone(), born, plan.microphone.clone()),
        };
        let file: File = Arc::default();
        let (s, c, f, t) = (state.clone(), clock.clone(), file.clone(), computer_track.clone());
        let video = std::thread::spawn(move || {
            super::brisk_thread();
            if let Err(e) = picture(&plan, &s, &c, &f, t) { s.fail("picture", e) }
        });
        {
            let g = state.begun.0.lock().unwrap();
            let _ = state.begun.1.wait_timeout_while(g, Duration::from_secs(8), |b| !*b).unwrap();
        }
        if let Some(e) = state.failure.lock().unwrap().clone() { return Err(e) }
        if file.lock().unwrap().is_none() { return Err("the screen did not start".into()) }
        let (s, c, f) = (state.clone(), clock.clone(), file.clone());
        let sound = std::thread::spawn(move || {
            super::brisk_thread();
            if let Err(e) = sounds(&s, &c, f, &mic_track, &computer_track, hear) { s.fail("sound", e) }
        });
        Ok(Recorder { state, clock, mic, video: Some(video), sound: Some(sound), file })
    }

    pub fn mic_alive(&self) -> bool { self.mic.alive() }
    pub fn failed(&self) -> Option<String> { self.state.failure.lock().unwrap().clone() }
    pub fn seconds(&self) -> f64 { self.clock.at(now().min(self.state.stop_at.load(SeqCst))) as f64 / 1e7 }
    pub fn want(&self, w: Want) { self.state.wants.lock().unwrap().push(w) }
    pub fn freeze(&self, i: Option<Arc<Image>>) { *self.state.frozen.lock().unwrap() = (i, true) }

    /// Ends the recording and closes the file. Returns its length.
    pub fn stop(&mut self) -> R<f64> {
        self.state.stop_at.fetch_min(now(), SeqCst);
        let length = self.seconds();
        for t in [self.video.take(), self.sound.take()].into_iter().flatten() { let _ = t.join(); }
        if let Some(f) = self.file.lock().unwrap().take() { f.finish((length * crate::mp4::VIDEO as f64) as u64).map_err(|e| e.to_string())? }
        if self.state.frames.load(SeqCst) == 0 { return Err(self.failed().unwrap_or("no picture".into())) }
        Ok(length)
    }
}

/// A copy in ordinary memory.
pub fn image(p: &CVPixelBuffer) -> R<Image> {
    let (w, h) = size(p);
    bytes(p, false, |mem, stride| {
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h { data.extend_from_slice(unsafe { std::slice::from_raw_parts(mem.add(y * stride), w * 4) }) }
        Image { w, h, data }
    })
}

fn from_image(i: &Image) -> R<Picture> {
    let p = blank(i.w, i.h)?;
    bytes(&p.0, true, |mem, stride| for (y, l) in i.data.chunks_exact(i.w * 4).enumerate() {
        unsafe { std::ptr::copy_nonoverlapping(l.as_ptr(), mem.add(y * stride), l.len()) }
    })?;
    Ok(p)
}

fn picture(plan: &Plan, state: &State, clock: &Clock, file: &File, computer: Arc<Track>) -> R<()> {
    let mut eye = Eye::open(plan, computer, clock.born)?;
    let shown = eye.size();
    let shrink = (1440.0 / shown.1 as f64).min(4096.0 / shown.0 as f64).min(1.0);
    let (w, h) = (((shown.0 as f64 * shrink) as usize & !1).max(128), ((shown.1 as f64 * shrink) as usize & !1).max(128));
    let enc = Pictures::open(file.clone(), w, h, plan.fps, plan.codec)?;
    *file.lock().unwrap() = Some(Writer::create(&plan.file, plan.codec, w as u32, h as u32).map_err(|e| e.to_string())?);
    *state.encoder.lock().unwrap() = format!("{} {w}x{h} {:?}", enc.name, enc.codec);

    let keeper = Keeper::new();
    // One for the video, one for the stills: these have the screen's full size.
    let (mut stamp, mut large) = (Stamp::default(), Stamp::default());
    let opening = Instant::now();
    let (mut live, mut frozen): (Option<Picture>, Option<Picture>) = (None, None);
    let (mut changed, mut index, mut full_at) = (false, -1i64, -1i64);
    let fps = plan.fps as i64;
    let frame_at = |k: i64| (k * 10_000_000 + fps / 2) / fps;
    loop {
        let t = now();
        if t >= state.stop_at.load(SeqCst) { break }
        if clock.paused() { std::thread::sleep(Duration::from_millis(20)); continue }
        let at = if live.is_some() { clock.at(t) } else { 0 };
        // The bindings leave things behind that only go away with this.
        objc2::rc::autoreleasepool(|_| -> R<()> {
            if let Some(p) = eye.look(plan, state, at)? {
                if live.replace(p).is_none() { state.begin() }
                if frozen.is_none() { changed = true }
            }
            let Some(now_live) = &live else {
                if opening.elapsed() > Duration::from_secs(4) { return Err("the screen gave no picture".into()) }
                std::thread::sleep(Duration::from_millis(3));
                return Ok(());
            };
            {
                let mut f = state.frozen.lock().unwrap();
                if std::mem::take(&mut f.1) {
                    frozen = f.0.as_deref().map(from_image).transpose()?;
                    changed = true;
                }
            }
            let shown = frozen.as_ref().unwrap_or(now_live);
            let i = at * fps / 10_000_000;
            if i <= index { return Ok(()) }
            if index > 0 && i > index + 1 { state.late.fetch_add((i - index - 1) as u32, SeqCst); }
            let second = at as f64 / 1e7;
            if changed || index < 0 || stamp.due(second) {
                if changed { state.changes.fetch_add(1, SeqCst); }
                match enc.fitted(&shown.0)? {
                    None => { state.late.fetch_add(1, SeqCst); changed = true }
                    Some(p) => {
                        bytes(&p, true, |mem, stride| unsafe { stamp.draw(mem, w, h, stride, second) })?;
                        // A full picture every 10 seconds, so that jumping around in the video is quick.
                        let full = full_at < 0 || at - full_at >= 100_000_000;
                        if full { full_at = at }
                        enc.add(&p, frame_at(i), full)?;
                        state.frames.fetch_add(1, SeqCst);
                        changed = false;
                    }
                }
            }
            index = i;
            let wants = std::mem::take(&mut *state.wants.lock().unwrap());
            for want in wants {
                let mut i = image(&shown.0)?;
                match want {
                    Want::Still(f) => {
                        unsafe { large.draw(i.data.as_mut_ptr(), i.w, i.h, i.w * 4, second) };
                        keeper.keep(i, f);
                    }
                    Want::Raw(x) => { let _ = x.send(i); }
                }
            }
            Ok(())
        })?;
        // Sleep until the next picture is due.
        let due = frame_at(index + 1) - clock.at(now());
        if due > 0 && live.is_some() { std::thread::sleep(Duration::from_nanos(due as u64 * 100)) }
    }
    drop(eye);
    enc.finish();
    Ok(())
}

fn sounds(state: &State, clock: &Clock, file: File, mic: &Track, computer: &Track, hear: impl Fn(Vec<f32>)) -> R<()> {
    const CHUNK: usize = 960; // 20 ms
    const BEHIND: i64 = 2_000_000; // 200 ms headroom so USB/Bluetooth/interface mic packets never drop
    let mut out = Sounds::open(file)?;
    let mut thin = Thinner::default();
    let (mut at, mut loud, mut n) = (0i64, 0f32, 0);
    loop {
        let stop = state.stop_at.load(SeqCst);
        let t = now() - BEHIND;
        let until = clock.at(t.min(stop)) * 48 / 10_000;
        let last = t >= stop;
        while at + CHUNK as i64 <= until || (last && at < until) {
            let time = at * 10_000 / 48;
            let place = at + (clock.when(time) - clock.born - time) * 48 / 10_000; // pauses are jumped over
            let mut voice = [[0f32; 2]; CHUNK];
            mic.add(place, &mut voice);
            let mut both = voice;
            computer.add(place, &mut both);
            out.add(&both)?;
            loud = loud.max(sound::loudness(&voice));
            state.loudest.fetch_max((voice.iter().fold(0f32, |m, s| m.max(s[0].abs())) * 100_000.0) as u32, SeqCst);
            n += 1;
            if n % 3 == 0 { state.level.store((std::mem::take(&mut loud) * 1000.0) as u32, SeqCst) }
            hear(thin.take(&voice));
            at += CHUNK as i64;
        }
        if last { break }
        std::thread::sleep(Duration::from_millis(10));
    }
    out.finish();
    Ok(())
}
