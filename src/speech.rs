//! Turns voice into text in its own process (`vrompt asr`): 16 kHz mono float32 PCM comes in on stdin,
//! JSON updates go out on stdout. Uses T3 Code's exact speech stack: NVIDIA Parakeet Unified EN 0.6B (offline full-attention
//! for final text + native buffered streaming for live pill captions) and Silero VAD v6.2, both on transcribe.cpp 0.6.0.
use crate::engine::{Engine, Runtime, Vad};
use crate::pieces::{FRAME, HighPass, RATE, Segment, Text, UtteranceTracker, normalize_speech};
use crate::settings::{Settings, log, speech_home};
use crate::words::{Line, clock, lines};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Said {
    Ready { ms: u64 },
    /// Live words from Parakeet Unified streaming, for the pill.
    Live { text: String },
    /// Somebody began or stopped speaking.
    Voice { on: bool },
    /// Finalized high-accuracy lines so far.
    Lines { lines: Vec<Line> },
    Note { text: String },
    Final { seconds: f64, live_cpu: f64, by: String, end_ms: u64 },
}

fn send(s: &Said) {
    let mut o = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut o, s)
        .map_err(std::io::Error::from)
        .and_then(|_| o.write_all(b"\n"))
        .and_then(|_| o.flush());
}

fn note(text: String) {
    send(&Said::Note { text });
}

pub const GGUF: &str = "parakeet-unified-en-0.6b-Q8_0.gguf";
pub const GGUF_SIZE: u64 = 731_357_568;
pub const VAD_GGUF: &str = "silero-vad-v6.2-F32.gguf";
pub const VAD_SIZE: u64 = 1_241_056;

fn user_home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

/// T3 Code's own Parakeet Unified model if installed, else Vrompt's copy.
pub fn gguf(home: &Path) -> PathBuf {
    let t3 = user_home().join(".t3/userdata/speech/models").join(GGUF);
    if std::fs::metadata(&t3).is_ok_and(|m| m.len() == GGUF_SIZE) {
        t3
    } else {
        home.join("models/parakeet").join(GGUF)
    }
}

/// T3 Code's own Silero VAD v6.2 model if installed, else Vrompt's copy.
pub fn vad_gguf(home: &Path) -> PathBuf {
    let t3 = user_home().join(".t3/userdata/speech/models").join(VAD_GGUF);
    if std::fs::metadata(&t3).is_ok_and(|m| m.len() == VAD_SIZE) {
        t3
    } else {
        home.join("models").join(VAD_GGUF)
    }
}

pub fn run() -> i32 {
    crate::os::set_low_priority(true);
    let home = speech_home();
    let clock0 = Instant::now();

    // Read raw 16 kHz mono f32 PCM on a dedicated thread so zero samples are lost while models load.
    let stopped = Arc::new(AtomicBool::new(false));
    let (sound_in, sound) = mpsc::channel::<Vec<f32>>();
    let s = stopped.clone();
    std::thread::spawn(move || {
        let (mut stdin, mut buf, mut have) = (std::io::stdin().lock(), [0u8; 6400], 0usize);
        while let Ok(n @ 1..) = stdin.read(&mut buf[have..]) {
            have += n;
            let whole = have & !3;
            if whole > 0 {
                let samples: Vec<f32> = buf[..whole].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                let _ = sound_in.send(samples);
                let rem = have - whole;
                buf.copy_within(whole..have, 0);
                have = rem;
            }
        }
        s.store(true, SeqCst);
    });

    let rt = match Runtime::open(&home.join("engine")) {
        Ok(rt) => rt,
        Err(e) => {
            note(format!("speech engine missing ({e}); run `vrompt setup`"));
            return 1;
        }
    };
    let vad_path = vad_gguf(&home);
    let mut vad = match Vad::load(rt.clone(), &vad_path) {
        Ok(v) => v,
        Err(e) => {
            note(format!("voice detector missing ({e}); run `vrompt setup`"));
            return 1;
        }
    };
    let model_path = gguf(&home);
    let words = Settings::load().words;
    let mut engine = match Engine::load(rt, &model_path, &words) {
        Ok(mut e) => {
            // Quick warmup so first streaming/offline pass is snappy.
            let _ = e.run(&[0.0; RATE / 2]);
            e
        }
        Err(e) => {
            note(format!("Parakeet model could not load ({e}); run `vrompt setup`"));
            return 1;
        }
    };
    let loaded_ms = clock0.elapsed().as_millis() as u64;
    send(&Said::Ready { ms: loaded_ms });

    let mut hp = HighPass::default();
    let mut tracker = UtteranceTracker::new(vad.frame_samples.max(FRAME));
    let mut text = Text::default();

    // Rolling audio buffer starting at absolute sample `base`.
    let mut pcm: Vec<f32> = Vec::new();
    let mut base: usize = 0;
    let mut stream_pos: usize = 0; // next sample index to feed to live Parakeet stream
    let mut live_prefix = String::new(); // committed text from earlier finalized segments for pill tail
    let mut last_live = String::new();
    let mut talking = false;

    let mut segments = 0usize;
    let mut failed = 0usize;
    let mut decode_busy = Duration::ZERO;
    let mut live_cpu = Duration::ZERO;
    let mut deferred: Vec<Segment> = Vec::new();

    let transcribe_segment = |engine: &mut Engine, seg: Segment, pcm: &[f32], base: usize, text: &mut Text, live_prefix: &mut String, segments: &mut usize, failed: &mut usize, decode_busy: &mut Duration| {
        let lo = seg.from.saturating_sub(base).min(pcm.len());
        let hi = seg.to.saturating_sub(base).min(pcm.len());
        if hi <= lo {
            return;
        }
        let mut slice = pcm[lo..hi].to_vec();
        normalize_speech(&mut slice);
        let t0 = Instant::now();
        *segments += 1;
        match engine.run(&slice) {
            Ok(mut words) => {
                let offset = (base + lo) as f64 / RATE as f64;
                for w in &mut words {
                    w.at = (w.at + offset).max(0.0);
                    w.end = (w.end + offset).max(w.at);
                }
                text.add(words);
                let out_lines = lines(&text.words);
                if let Some(last_line) = out_lines.last() {
                    *live_prefix = tail(&last_line.text);
                }
                send(&Said::Lines { lines: out_lines });
            }
            Err(e) => {
                *failed += 1;
                note(format!("segment {} at {} failed: {e}", *segments, clock(seg.at())));
            }
        }
        *decode_busy += t0.elapsed();
    };

    while let Ok(mut chunk) = sound.recv() {
        let t_live = Instant::now();
        hp.process(&mut chunk);
        pcm.extend_from_slice(&chunk);
        let fed = base + pcm.len();

        let probs = match vad.stream_feed(&chunk) {
            Ok(p) => p,
            Err(e) => {
                note(format!("vad: {e}"));
                Vec::new()
            }
        };
        let cut = tracker.push(&probs);
        let now_talking = tracker.talking();
        if now_talking != talking {
            talking = now_talking;
            send(&Said::Voice { on: talking });
        }

        let in_game = !stopped.load(SeqCst) && crate::os::game_on_screen();
        if in_game {
            deferred.extend(cut);
        } else {
            let mut finalized_any = false;
            for seg in deferred.drain(..).chain(cut) {
                transcribe_segment(&mut engine, seg, &pcm, base, &mut text, &mut live_prefix, &mut segments, &mut failed, &mut decode_busy);
                finalized_any = true;
            }
            if finalized_any {
                stream_pos = fed;
            }
        }

        // Live words in the pill using Parakeet Unified's own native buffered streaming!
        if !stopped.load(SeqCst) && !in_game && tracker.has_open() {
            let min_pos = tracker.keep_from().max(base);
            if stream_pos < min_pos {
                stream_pos = min_pos;
            }
            // Feed in chunks of >= 160 ms (2560 samples) so streaming calls are batched efficiently.
            if fed >= stream_pos + 2560 {
                let lo = stream_pos - base;
                let live_slice = &pcm[lo..];
                stream_pos = fed;
                match engine.stream_feed(live_slice) {
                    Ok(Some(partial)) if !partial.is_empty() => {
                        let combined = if live_prefix.is_empty() {
                            tail(&partial)
                        } else {
                            tail(&format!("{live_prefix} {partial}"))
                        };
                        if combined != last_live {
                            last_live = combined;
                            send(&Said::Live { text: last_live.clone() });
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        note(format!("live stream: {e}"));
                    }
                }
            }
        } else if !tracker.has_open() {
            engine.stream_reset();
            stream_pos = fed;
        }

        // Drop old PCM that can no longer be needed (never drop audio still needed by deferred game segments).
        let keep = deferred.first().map_or(tracker.keep_from(), |d| d.from.min(tracker.keep_from()));
        if keep > base + 5 * RATE {
            let drop_n = (keep - base).min(pcm.len());
            pcm.drain(..drop_n);
            base += drop_n;
            stream_pos = stream_pos.max(base);
        }
        live_cpu += t_live.elapsed();
    }

    // Recording stopped: prioritize finishing the final transcript as fast as possible!
    let end = Instant::now();
    crate::os::set_low_priority(false);
    for seg in deferred.drain(..) {
        transcribe_segment(&mut engine, seg, &pcm, base, &mut text, &mut live_prefix, &mut segments, &mut failed, &mut decode_busy);
    }
    if let Ok(probs) = vad.stream_flush() {
        for seg in tracker.push(&probs) {
            transcribe_segment(&mut engine, seg, &pcm, base, &mut text, &mut live_prefix, &mut segments, &mut failed, &mut decode_busy);
        }
    }
    let total_samples = base + pcm.len();
    if let Some(seg) = tracker.finish(total_samples) {
        transcribe_segment(&mut engine, seg, &pcm, base, &mut text, &mut live_prefix, &mut segments, &mut failed, &mut decode_busy);
    }
    text.close();
    send(&Said::Lines { lines: lines(&text.words) });

    let seconds = total_samples as f64 / RATE as f64;
    let by = format!(
        "parakeet unified on {}, loaded in {loaded_ms} ms, {segments} segments in {} ms, {failed} failed",
        engine.backend,
        decode_busy.as_millis()
    );
    send(&Said::Final {
        seconds,
        live_cpu: (live_cpu.as_secs_f64() * 100.0).round() / 100.0,
        by,
        end_ms: end.elapsed().as_millis() as u64,
    });
    // The graphics driver takes its time to unload; nobody has to wait for that.
    crate::os::leave_now()
}

/// Warms up Parakeet Unified (compiles GPU shaders on first run) and verifies Silero VAD v6.2 loads cleanly.
pub fn warm_up() -> Result<String, String> {
    let home = speech_home();
    let words = Settings::load().words;
    let rt = Runtime::open(&home.join("engine"))?;
    let mut vad = Vad::load(rt.clone(), &vad_gguf(&home))?;
    let _ = vad.stream_feed(&[0.0; FRAME * 4])?;
    let mut e = Engine::load(rt, &gguf(&home), &words)?;
    for s in [1, 4, 9, 15] {
        e.run(&vec![0.0; s * RATE])?;
    }
    Ok(format!("parakeet unified on {} + silero vad v6.2", e.backend))
}

fn tail(s: &str) -> String {
    let from = s.char_indices().rev().nth(159).map_or(0, |(i, _)| i);
    if from == 0 {
        return s.into();
    }
    s[from..].split_once(' ').map_or(&s[from..], |x| x.1).into()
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
    sound: Mutex<Option<mpsc::Sender<Vec<f32>>>>,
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
                let (tx, rx) = mpsc::channel::<Vec<f32>>();
                let (mut to, from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
                std::thread::spawn(move || {
                    for x in rx {
                        let b: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
                        if to.write_all(&b).is_err() {
                            break;
                        }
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

    pub fn feed(&self, voice: Vec<f32>) {
        if let Some(s) = &*self.sound.lock().unwrap() {
            let _ = s.send(voice);
        }
    }

    /// No more sound: wait for Parakeet Unified to finish transcribing.
    pub fn finish(&self, length: f64) -> Vec<Line> {
        self.sound.lock().unwrap().take();
        let limit = Duration::from_secs_f64((30.0 + length * 0.30).max(30.0));
        let (h, late) = self.heard.1.wait_timeout_while(self.heard.0.lock().unwrap(), limit, |h| !h.done).unwrap();
        if late.timed_out() {
            log("speech: timed out waiting for final transcript");
        }
        let mut l = h.lines.clone();
        if l.is_empty() && !h.live.is_empty() {
            l.push(Line { at: 0.0, end: length, text: h.live.clone() });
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
    if rate != RATE as u32 {
        return Err("the wav has to be 16 kHz".into());
    }
    let c = Client::start(|s| match s {
        Said::Note { text } | Said::Final { by: text, .. } => eprintln!("{text}"),
        Said::Live { text } => eprintln!("[live] {text}"),
        _ => {}
    });
    let t = Instant::now();
    for (i, x) in voice.chunks(1600).enumerate() {
        let f: Vec<f32> = x.iter().map(|&v| v as f32 / 32768.0).collect();
        c.feed(f);
        let due = Duration::from_secs_f64(i as f64 * 0.1 / speed);
        std::thread::sleep(due.saturating_sub(t.elapsed()));
    }
    let t = Instant::now();
    let l = c.finish(voice.len() as f64 / RATE as f64);
    for x in l {
        println!("{} {}", clock(x.at), x.text);
    }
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
}
