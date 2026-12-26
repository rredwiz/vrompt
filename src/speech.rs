//! Turns the voice into text, in a process of its own (`vrompt asr`): 16 kHz mono 16-bit sound comes in on stdin, one json line
//! per change goes out on stdout. The good model works on every piece as soon as it is spoken, so little is left to do at the
//! stop. While a game fills the screen it waits. When stdin ends the text is finished and the process with its models is gone.
use crate::engine::Engine;
use crate::pieces::{Cutter, Phrase, Piece, RATE, Text, on_time};
use crate::settings::{Settings, log, speech_home};
use crate::words::{Line, Word, clock, from_tokens, lines};
use serde::{Deserialize, Serialize};
use sherpa_onnx::*;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Said {
    Ready { ms: u64 },
    /// The last words, for the pill.
    Live { text: String },
    /// Somebody began or stopped to speak.
    Voice { on: bool },
    /// The good text so far, all of it.
    Lines { lines: Vec<Line> },
    Note { text: String },
    Final { seconds: f64, live_cpu: f64, by: String, end_ms: u64 },
}

fn send(s: &Said) {
    let mut o = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut o, s).map_err(std::io::Error::from).and_then(|_| o.write_all(b"\n")).and_then(|_| o.flush());
}
fn note(text: String) {
    send(&Said::Note { text });
}

const GGUF: &str = "parakeet-unified-en-0.6b-Q8_0.gguf";
pub const GGUF_SIZE: u64 = 731_357_568;

/// T3 Code's own file if it is there, else the copy of this program.
pub fn gguf(home: &Path) -> PathBuf {
    let user = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let t3 = user.join(".t3/userdata/speech/models").join(GGUF);
    if std::fs::metadata(&t3).is_ok_and(|m| m.len() == GGUF_SIZE) { t3 } else { home.join("models/parakeet").join(GGUF) }
}

struct Job {
    piece: Piece,
    pcm: Vec<f32>,
    /// How many words the live model heard there.
    heard: usize,
}

pub fn run() -> i32 {
    // Below the game and everything else, whatever happens.
    crate::os::set_low_priority(true);
    let home = speech_home();
    let models = home.join("models");
    let clock0 = Instant::now();

    // The sound is read on a thread of its own: loading the models takes a second and nothing may be lost.
    let stopped = Arc::new(AtomicBool::new(false));
    let (sound_in, sound) = mpsc::channel::<Vec<i16>>();
    let s = stopped.clone();
    std::thread::spawn(move || {
        let (mut stdin, mut buf, mut have) = (std::io::stdin().lock(), [0u8; 3200], 0);
        while let Ok(n @ 1..) = stdin.read(&mut buf[have..]) {
            have += n;
            let whole = have & !1;
            let _ = sound_in.send(buf[..whole].as_chunks().0.iter().map(|b| i16::from_le_bytes(*b)).collect());
            buf[0] = buf[have - 1];
            have &= 1;
        }
        s.store(true, SeqCst);
    });

    let (jobs, work) = mpsc::channel::<Job>();
    let (s, h) = (stopped.clone(), home.clone());
    let writer = std::thread::spawn(move || write(&h, work, &s));

    let Some(vad) = vad(&models) else {
        note(format!("no voice detector in {}", models.display()));
        return 1;
    };
    let online = online(&models);
    if online.is_none() {
        note("no live words: the model did not load".into());
    }
    let stream = online.as_ref().map(|o| o.create_stream());
    send(&Said::Ready { ms: clock0.elapsed().as_millis() as u64 });

    let (mut cutter, mut heard) = (Cutter::default(), 0);
    let mut pcm: Vec<i16> = Vec::new(); // what may still be needed; begins at sample `base`
    let (mut base, mut looked) = (0usize, 0usize);
    let (mut done, mut last, mut live_from, mut talking) = (String::new(), String::new(), 0usize, false);
    let mut cpu = Duration::ZERO;

    let float = |x: &[i16]| x.iter().map(|&v| v as f32 / 32768.0).collect::<Vec<f32>>();
    let cut = |piece: Option<Piece>, heard: &mut usize, pcm: &[i16], base: usize| {
        if let Some(p) = piece {
            let to = p.to.min(base + pcm.len());
            let pcm = float(&pcm[p.from.saturating_sub(base)..to - base]);
            let _ = jobs.send(Job { piece: p, pcm, heard: std::mem::take(heard) });
        }
    };
    let words_now = |stream: Option<&OnlineStream>| match (&online, stream) {
        (Some(o), Some(s)) => tidy(&o.get_result(s).map(|r| r.text).unwrap_or_default()),
        _ => String::new(),
    };

    while let Ok(chunk) = sound.recv() {
        let w = Instant::now();
        pcm.extend(chunk);
        let fed = base + pcm.len();
        while looked + 512 <= fed {
            vad.accept_waveform(&float(&pcm[looked - base..looked + 512 - base]));
            looked += 512;
        }
        let now = vad.detected();
        if now != talking {
            talking = now;
            send(&Said::Voice { on: now });
            if now {
                live_from = live_from.max(looked.saturating_sub(RATE / 2)).max(base);
            }
        }
        // Live words only while somebody speaks: silence costs nothing. After the stop nobody reads them any more.
        if let (Some(o), Some(st), true, false) = (&online, &stream, talking, stopped.load(SeqCst)) {
            st.accept_waveform(RATE as i32, &float(&pcm[live_from - base..]));
            live_from = fed;
            while o.is_ready(st) {
                o.decode(st);
            }
            let all = format!("{done} {}", words_now(Some(st)));
            let all = tail(all.trim());
            if all != last {
                last = all;
                send(&Said::Live { text: last.clone() });
            }
        }
        while let Some(seg) = vad.front() {
            let p = Phrase { from: seg.start().max(0) as usize, to: seg.start().max(0) as usize + seg.n() as usize };
            vad.pop();
            let piece = cutter.add(p);
            cut(piece, &mut heard, &pcm, base);
            if let (Some(o), Some(st)) = (&online, &stream) {
                // The rest of the phrase, and enough silence after it to push its last word out.
                st.accept_waveform(RATE as i32, &float(&pcm[live_from.min(fed) - base..]));
                st.accept_waveform(RATE as i32, &[0.0; RATE / 2]);
                live_from = fed;
                while o.is_ready(st) {
                    o.decode(st);
                }
                let words = words_now(Some(st));
                heard += words.split_whitespace().count();
                done = tail(format!("{done} {words}").trim());
                o.reset(st);
            }
        }
        if !talking {
            let piece = cutter.quiet(looked);
            cut(piece, &mut heard, &pcm, base);
        }
        // A piece is at most about 30 s old when it is cut.
        if pcm.len() > 90 * RATE {
            let old = pcm.len() - 45 * RATE;
            pcm.drain(..old);
            base += old;
            live_from = live_from.max(base);
        }
        cpu += w.elapsed();
    }

    let end = Instant::now();
    // Now somebody waits for the text: behind a game or a busy computer it would take ten times as long.
    crate::os::set_low_priority(false);
    vad.flush();
    while let Some(seg) = vad.front() {
        let from = seg.start().max(0) as usize;
        let piece = cutter.add(Phrase { from, to: from + seg.n() as usize });
        cut(piece, &mut heard, &pcm, base);
        vad.pop();
    }
    let piece = cutter.close();
    cut(piece, &mut heard, &pcm, base);
    drop(jobs);
    let seconds = (base + pcm.len()) as f64 / RATE as f64;
    let by = writer.join().unwrap_or_else(|_| "stopped by an error".into());
    send(&Said::Final { seconds, live_cpu: (cpu.as_secs_f64() * 100.0).round() / 100.0, by, end_ms: end.elapsed().as_millis() as u64 });
    // The graphics driver takes its time to unload; nobody has to wait for that.
    crate::os::leave_now()
}

/// The good text, piece by piece.
fn write(home: &Path, work: mpsc::Receiver<Job>, stopped: &AtomicBool) -> String {
    let words = Settings::load().words;
    let start = Instant::now();
    let (dir, model) = (home.join("engine"), gguf(home));
    // Loaded on the side: after a new graphics driver the first time takes most of a minute, and nobody should wait for that.
    let (tx, loading) = mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(test_slow_model)]
        std::thread::sleep(Duration::from_secs(60));
        let e = Engine::load(&dir, &model, true, &words)
            .or_else(|e| {
                note(format!("graphics card: {e}; the processor does it"));
                Engine::load(&dir, &model, false, &words)
            })
            .and_then(|mut e| e.run(&[0.0; RATE]).map(|_| e)) // warms it up
            .inspect_err(|e| note(format!("no good model, the small one does it: {e}")));
        let _ = tx.send(e.ok());
    });
    let (mut engine, mut arrived, mut loaded, mut since_stop) = (None::<Engine>, false, 0, None);
    let mut small: Option<Option<OfflineRecognizer>> = None;
    let (mut text, mut pieces, mut filled, mut failed, mut waited, mut busy) = (Text::default(), 0, 0, 0, Duration::ZERO, Duration::ZERO);
    let mut after_stop = 0;
    for job in work {
        pieces += 1;
        let t = Instant::now();
        while !stopped.load(SeqCst) && crate::os::game_on_screen() {
            std::thread::sleep(Duration::from_millis(250));
        }
        waited += t.elapsed();
        after_stop += stopped.load(SeqCst) as usize;
        let t = Instant::now();
        while !arrived {
            match loading.recv_timeout(Duration::from_millis(100)) {
                Ok(e) => (engine, arrived, loaded) = (e, true, start.elapsed().as_millis()),
                Err(mpsc::RecvTimeoutError::Disconnected) => arrived = true,
                Err(_) if stopped.load(SeqCst) && since_stop.get_or_insert(Instant::now()).elapsed() > Duration::from_secs(4) => break,
                Err(_) => {}
            }
        }
        let place = || format!("piece {pieces} at {}", clock(job.piece.at()));
        let good = match engine.as_mut().map(|e| e.run(&job.pcm)) {
            Some(Ok(w)) => Some(w),
            Some(Err(e)) => {
                failed += 1;
                note(format!("{} failed, the small model does it: {e}", place()));
                None
            }
            None => None,
        };
        // Now and then the good model leaves a whole phrase out. The live one heard it, so the small one takes over there.
        let skipped = good.as_ref().is_none_or(|g| job.heard >= 4 && g.len() * 2 < job.heard);
        let mut part = good.unwrap_or_default();
        let mut late = 0.3;
        if skipped {
            let model = small.get_or_insert_with(|| offline(&home.join("models")));
            match model.as_ref().and_then(|m| draft(m, &job.pcm)) {
                Some(d) if d.len() > part.len() => (part, late, filled) = (d, 0.1, filled + 1),
                Some(_) => {}
                None => note(format!("{}: the small model gave nothing either", place())),
            }
        }
        let from = job.piece.from as f64 / RATE as f64;
        for w in &mut part {
            (w.at, w.end) = (w.at + from, w.end + from);
        }
        text.add(on_time(part, &job.piece.phrases, late));
        send(&Said::Lines { lines: lines(&text.words) });
        busy += t.elapsed();
    }
    text.close();
    send(&Said::Lines { lines: lines(&text.words) });
    let by = match &engine {
        Some(e) => format!("parakeet unified on {}", e.backend),
        None if arrived || pieces == 0 => "small model".into(),
        None => "small model, the good one was not ready in time".into(),
    };
    format!("{by}, loaded in {loaded} ms, {pieces} pieces in {} ms, {after_stop} after the stop, waited {} s for a game, {filled} from the small model, {failed} failed", busy.as_millis(), waited.as_secs())
}

/// The first time, the graphics driver translates the model's programs for this card. Better now than in the first recording.
pub fn warm_up() -> Result<String, String> {
    let home = speech_home();
    let words = Settings::load().words;
    let mut e = Engine::load(&home.join("engine"), &gguf(&home), true, &words).or_else(|_| Engine::load(&home.join("engine"), &gguf(&home), false, &words))?;
    for s in [1, 4, 9, 15] { e.run(&vec![0.0; s * RATE])?; }
    if online(&home.join("models")).is_none() || offline(&home.join("models")).is_none() { return Err("the small models do not load".into()) }
    Ok(format!("parakeet unified on {}", e.backend))
}

fn draft(m: &OfflineRecognizer, pcm: &[f32]) -> Option<Vec<Word>> {
    let s = m.create_stream();
    s.accept_waveform(RATE as i32, pcm);
    m.decode(&s);
    let r = s.get_result()?;
    Some(from_tokens(0.0, &r.tokens, r.timestamps.as_deref()?))
}

fn tail(s: &str) -> String {
    let from = s.char_indices().rev().nth(159).map_or(0, |(i, _)| i);
    if from == 0 { return s.into() }
    s[from..].split_once(' ').map_or(&s[from..], |x| x.1).into()
}

/// The small live model writes in capitals.
fn tidy(s: &str) -> String {
    s.to_lowercase().split_whitespace().map(|w| if w == "i" { "I" } else { w }).collect::<Vec<_>>().join(" ")
}

fn file(dir: &Path, stem: &str) -> Option<String> {
    [".int8.onnx", ".onnx"].iter().map(|e| dir.join(format!("{stem}{e}"))).find(|p| p.exists()).map(|p| p.to_string_lossy().into())
}

fn online(models: &Path) -> Option<OnlineRecognizer> {
    let d = models.join("live-480ms");
    let mut c = OnlineRecognizerConfig::default();
    c.feat_config.sample_rate = RATE as i32;
    c.feat_config.feature_dim = 80;
    c.model_config.transducer = OnlineTransducerModelConfig { encoder: Some(file(&d, "encoder")?), decoder: file(&d, "decoder"), joiner: file(&d, "joiner") };
    c.model_config.tokens = Some(d.join("tokens.txt").to_string_lossy().into());
    c.model_config.num_threads = 1;
    c.model_config.provider = Some("cpu".into());
    c.decoding_method = Some("greedy_search".into());
    OnlineRecognizer::create(&c)
}

fn offline(models: &Path) -> Option<OfflineRecognizer> {
    let d = models.join("final");
    let mut c = OfflineRecognizerConfig::default();
    c.model_config.transducer = OfflineTransducerModelConfig { encoder: Some(file(&d, "encoder")?), decoder: file(&d, "decoder"), joiner: file(&d, "joiner") };
    c.model_config.tokens = Some(d.join("tokens.txt").to_string_lossy().into());
    c.model_config.model_type = Some("nemo_transducer".into());
    c.model_config.num_threads = 2;
    c.model_config.provider = Some("cpu".into());
    c.decoding_method = Some("greedy_search".into());
    OfflineRecognizer::create(&c)
}

fn vad(models: &Path) -> Option<VoiceActivityDetector> {
    let f = models.join("silero_vad.onnx");
    if !f.exists() { return None }
    let c = VadModelConfig {
        silero_vad: SileroVadModelConfig { model: Some(f.to_string_lossy().into()), threshold: 0.35, min_silence_duration: 0.5, min_speech_duration: 0.2, window_size: 512, max_speech_duration: 14.0 },
        sample_rate: RATE as i32,
        num_threads: 1,
        provider: Some("cpu".into()),
        ..Default::default()
    };
    VoiceActivityDetector::create(&c, 60.0)
}

// ---------------------------------------------------------------- the other end

#[derive(Default)]
struct Heard {
    lines: Vec<Line>,
    live: String,
    done: bool,
}

/// Starts the speech process and listens to it.
pub struct Client {
    sound: Mutex<Option<mpsc::Sender<Vec<i16>>>>,
    heard: Arc<(Mutex<Heard>, Condvar)>,
}

impl Client {
    pub fn start(on: impl Fn(&Said) + Send + 'static) -> Client {
        let heard = Arc::new((Mutex::new(Heard::default()), Condvar::new()));
        let mut c = std::process::Command::new(std::env::current_exe().unwrap_or_default());
        c.arg("asr").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        crate::os::no_window(&mut c);
        let sound = match c.spawn() {
            Ok(mut child) => {
                // Sound must never wait for the recogniser, so writing has its own thread and queue.
                let (tx, rx) = mpsc::channel::<Vec<i16>>();
                let (mut to, from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
                std::thread::spawn(move || {
                    for x in rx {
                        let b: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
                        if to.write_all(&b).is_err() { break }
                    }
                });
                let h = heard.clone();
                std::thread::spawn(move || {
                    for s in std::io::BufReader::new(from).lines().map_while(Result::ok) {
                        let Ok(s) = serde_json::from_str::<Said>(&s) else { continue };
                        match &s {
                            Said::Live { text } => h.0.lock().unwrap().live = text.clone(),
                            Said::Lines { lines } => h.0.lock().unwrap().lines = lines.clone(),
                            Said::Note { text } => log(&format!("speech: {text}")),
                            Said::Final { .. } => {
                                log(&format!("speech: {}", serde_json::to_string(&s).unwrap_or_default()));
                                h.0.lock().unwrap().done = true;
                                h.1.notify_all();
                            }
                            _ => {}
                        }
                        on(&s);
                    }
                    let _ = child.wait();
                    h.0.lock().unwrap().done = true;
                    h.1.notify_all();
                });
                Some(tx)
            }
            Err(e) => {
                log(&format!("speech: {e}"));
                heard.0.lock().unwrap().done = true;
                None
            }
        };
        Client { sound: Mutex::new(sound), heard }
    }

    pub fn feed(&self, voice: Vec<i16>) {
        if let Some(s) = &*self.sound.lock().unwrap() {
            let _ = s.send(voice);
        }
    }

    /// No more sound: wait for the rest of the text. If that takes too long, what is there already has to do.
    pub fn finish(&self, length: f64) -> Vec<Line> {
        self.sound.lock().unwrap().take();
        let limit = Duration::from_secs_f64(15.0 + length * 0.12);
        let (h, late) = self.heard.1.wait_timeout_while(self.heard.0.lock().unwrap(), limit, |h| !h.done).unwrap();
        if late.timed_out() {
            log("speech: too slow, the end is missing in the text");
        }
        let mut l = h.lines.clone();
        if l.is_empty() && !h.live.is_empty() {
            l.push(Line { at: 0.0, text: h.live.clone() });
        }
        l.iter_mut().for_each(|x| x.at = x.at.min(length));
        l
    }

    /// It ended although nobody told it to: there will be no text.
    pub fn gone(&self) -> bool {
        self.heard.0.lock().unwrap().done
    }
}

/// The samples of a 16-bit mono wav and its rate.
pub fn wav(file: &str) -> Result<(Vec<i16>, u32), String> {
    let b = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let (mut o, mut rate) = (12, 0);
    while let Some(head) = b.get(o..o + 8) {
        let n = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
        let body = &b[o + 8..b.len().min(o + 8 + n)];
        match &head[..4] {
            b"fmt " if body.len() >= 16 && body[2..4] == [1, 0] && body[14..16] == [16, 0] => rate = u32::from_le_bytes(body[4..8].try_into().unwrap()),
            b"data" if rate > 0 => return Ok((body.as_chunks().0.iter().map(|x| i16::from_le_bytes(*x)).collect(), rate)),
            _ => {}
        }
        o += 8 + n + (n & 1);
    }
    Err(format!("{file}: not a 16-bit mono wav"))
}

/// Test: a 16 kHz mono wav instead of a recording, in real time or faster; prints the text the clipboard would get.
pub fn try_wav(file: &str, speed: f64) -> Result<(), String> {
    let (voice, rate) = wav(file)?;
    if rate != RATE as u32 { return Err("the wav has to be 16 kHz".into()) }
    let c = Client::start(|s| if let Said::Note { text } | Said::Final { by: text, .. } = s { eprintln!("{text}") });
    let t = Instant::now();
    for (i, x) in voice.chunks(1600).enumerate() {
        c.feed(x.to_vec());
        let due = Duration::from_secs_f64(i as f64 * 0.1 / speed);
        std::thread::sleep(due.saturating_sub(t.elapsed()));
    }
    let t = Instant::now();
    let l = c.finish(voice.len() as f64 / RATE as f64);
    for x in l { println!("{} {}", clock(x.at), x.text) }
    println!("({} ms after the stop)", t.elapsed().as_millis());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_tail_starts_with_a_whole_word() {
        assert_eq!(tail("short"), "short");
        let t = tail(&"wörd ".repeat(60));
        assert!(t.starts_with("wörd ") && t.chars().count() <= 160);
    }
    #[test]
    fn live_words_are_tidy() {
        assert_eq!(tidy(" THEN I SAID  IT'S "), "then I said it's");
    }
}
