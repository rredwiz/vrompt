//! Audio conditioning and natural-utterance segmentation for Parakeet Unified EN 0.6B.
//!
//! Parakeet Unified runs full attention cleanly up to 120 seconds (and local attention beyond), so unlike small models
//! it should NEVER be chopped mid-sentence every 14 seconds. We only cut an utterance after a real natural pause (2.0 s of
//! silence) or at the quietest valley near 90 s during uninterrupted rambling — with zero overlapping audio between segments.
use crate::words::Word;

pub const RATE: usize = 16_000;
pub const FRAME: usize = 512; // 32 ms at 16 kHz (Silero VAD v6.2 frame size)

/// First-order 60 Hz high-pass / DC-blocking filter for 16 kHz mono speech.
/// Removes DC bias and desk/AC rumble that degrades VAD and spectrogram accuracy.
pub struct HighPass {
    prev_x: f32,
    prev_y: f32,
}

impl Default for HighPass {
    fn default() -> Self {
        HighPass { prev_x: 0.0, prev_y: 0.0 }
    }
}

impl HighPass {
    pub fn process(&mut self, samples: &mut [f32]) {
        // alpha = RC / (RC + dt) for fc ≈ 60 Hz at 16 kHz => ~0.977
        const ALPHA: f32 = 0.977;
        for x in samples.iter_mut() {
            let cur = if x.is_finite() { *x } else { 0.0 };
            let y = ALPHA * (self.prev_y + cur - self.prev_x);
            self.prev_x = cur;
            self.prev_y = y;
            *x = y.clamp(-1.0, 1.0);
        }
    }
}

/// Safely boosts a quiet microphone's already-detected speech segment so Parakeet gets healthy input levels,
/// without ever amplifying pure background silence.
pub fn normalize_speech(pcm: &mut [f32]) {
    let peak = pcm.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    if peak > 0.004 && peak < 0.30 {
        let gain = (0.70 / peak).min(12.0);
        for v in pcm.iter_mut() {
            *v = (*v * gain).clamp(-1.0, 1.0);
        }
    }
}

/// One clean, non-overlapping speech segment `[from .. to)` (in absolute 16 kHz samples) ready for offline transcription.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub from: usize,
    pub to: usize,
    pub speech_start: usize,
}

impl Segment {
    pub fn at(&self) -> f64 {
        self.speech_start as f64 / RATE as f64
    }
}

/// Tracks Silero VAD v6.2 frame probabilities to emit:
/// 1. Real-time speaking state (`talking()`) for still capture and live streaming, and
/// 2. Long, natural, non-overlapping `Segment`s for full-attention offline Parakeet Unified transcription.
pub struct UtteranceTracker {
    frame_samples: usize,
    /// Total frames observed so far.
    total_frames: usize,
    /// Frame index of the earliest sample we may include in the next segment (prevents overlap).
    floor_frame: usize,
    /// Live speaking state (with hysteresis).
    speaking: bool,
    /// Consecutive frames above speech onset threshold.
    onset_run: usize,
    /// Consecutive quiet frames since last speech.
    quiet_run: usize,
    /// Open utterance: first speech frame, last speech frame, and per-frame probabilities since `open_base`.
    open: Option<OpenUtterance>,
}

struct OpenUtterance {
    first_speech: usize,
    last_speech: usize,
    probs_from: usize,
    probs: Vec<f32>,
}

impl UtteranceTracker {
    pub fn new(frame_samples: usize) -> Self {
        UtteranceTracker {
            frame_samples: frame_samples.max(1),
            total_frames: 0,
            floor_frame: 0,
            speaking: false,
            onset_run: 0,
            quiet_run: 0,
            open: None,
        }
    }

    pub fn talking(&self) -> bool {
        self.speaking
    }

    pub fn has_open(&self) -> bool {
        self.open.is_some()
    }

    /// The earliest sample index still needed in memory.
    pub fn keep_from(&self) -> usize {
        let pad_frames = (RATE / 2) / self.frame_samples; // 0.5 s pre-roll
        let frame = match &self.open {
            Some(u) => u.first_speech.saturating_sub(pad_frames).max(self.floor_frame),
            None => self.total_frames.saturating_sub(pad_frames).max(self.floor_frame),
        };
        frame * self.frame_samples
    }

    /// Processes a batch of Silero VAD frame probabilities (each covering `frame_samples`, ~32 ms)
    /// and returns any finalized segments.
    pub fn push(&mut self, probs: &[f32]) -> Vec<Segment> {
        const ONSET_PROB: f32 = 0.40;
        const CONTINUE_PROB: f32 = 0.25;
        const ONSET_FRAMES: usize = 2; // 64 ms to reject clicks
        const TALK_QUIET_FRAMES: usize = 14; // ~450 ms quiet ends live `talking` indicator
        const PAUSE_CUT_FRAMES: usize = 62; // ~2.0 s natural pause finalizes utterance
        const MIN_UTTERANCE_FRAMES: usize = 45; // ~1.4 s before pausing cuts early (keeps short "um... yeah" attached to next thought)
        const MAX_UTTERANCE_FRAMES: usize = 2812; // ~90 s max continuous speech before valley split
        const VALLEY_SCAN_FRAMES: usize = 468; // scan last ~15 s for quietest split point
        const PAD_BEFORE_FRAMES: usize = 12; // ~384 ms pre-pad
        const PAD_AFTER_FRAMES: usize = 12; // ~384 ms post-pad

        let mut out = Vec::new();
        for &p in probs {
            let idx = self.total_frames;
            self.total_frames += 1;

            let voiced = p >= ONSET_PROB || (p >= CONTINUE_PROB && self.speaking);
            if p >= ONSET_PROB {
                self.onset_run += 1;
                self.quiet_run = 0;
                if self.onset_run >= ONSET_FRAMES {
                    self.speaking = true;
                }
            } else if p >= CONTINUE_PROB && self.speaking {
                self.quiet_run = 0;
            } else {
                self.onset_run = 0;
                self.quiet_run += 1;
                if self.quiet_run >= TALK_QUIET_FRAMES {
                    self.speaking = false;
                }
            }

            if self.speaking {
                match &mut self.open {
                    Some(u) => {
                        if voiced {
                            u.last_speech = idx;
                        }
                        u.probs.push(p);
                    }
                    None => {
                        let start = idx.saturating_sub(ONSET_FRAMES - 1);
                        self.open = Some(OpenUtterance {
                            first_speech: start,
                            last_speech: idx,
                            probs_from: idx,
                            probs: vec![p],
                        });
                    }
                }
            } else if let Some(u) = &mut self.open {
                u.probs.push(p);
            }

            if let Some(u) = &self.open {
                let speech_len = u.last_speech.saturating_sub(u.first_speech) + 1;
                let trailing_silence = idx.saturating_sub(u.last_speech);

                // Case 1: Genuine natural pause (>= 2.0 s of silence) after meaningful speech.
                if trailing_silence >= PAUSE_CUT_FRAMES && speech_len >= MIN_UTTERANCE_FRAMES {
                    let u = self.open.take().unwrap();
                    let from_f = u.first_speech.saturating_sub(PAD_BEFORE_FRAMES).max(self.floor_frame);
                    let to_f = (u.last_speech + PAD_AFTER_FRAMES).min(self.total_frames);
                    self.floor_frame = to_f;
                    out.push(Segment {
                        from: from_f * self.frame_samples,
                        to: to_f * self.frame_samples,
                        speech_start: u.first_speech * self.frame_samples,
                    });
                // Case 2: Continuous rambling reached ~90 s — split at the quietest valley in the last 15 s.
                } else if idx.saturating_sub(u.first_speech) >= MAX_UTTERANCE_FRAMES {
                    let mut u = self.open.take().unwrap();
                    let scan_len = u.probs.len().min(VALLEY_SCAN_FRAMES);
                    let scan_start = u.probs.len() - scan_len;
                    // Find the 10-frame (~320 ms) window with lowest average speech probability.
                    const WIN: usize = 10;
                    let mut best_rel = scan_len.saturating_sub(1);
                    let mut best_sum = f32::INFINITY;
                    if scan_len >= WIN {
                        for rel in 0..=scan_len - WIN {
                            let s: f32 = u.probs[scan_start + rel..scan_start + rel + WIN].iter().sum();
                            if s < best_sum {
                                best_sum = s;
                                best_rel = rel + WIN / 2;
                            }
                        }
                    }
                    let split_frame = (u.probs_from + scan_start + best_rel).max(u.first_speech + 1);
                    let from_f = u.first_speech.saturating_sub(PAD_BEFORE_FRAMES).max(self.floor_frame);
                    let to_f = split_frame.min(self.total_frames);
                    self.floor_frame = to_f;
                    out.push(Segment {
                        from: from_f * self.frame_samples,
                        to: to_f * self.frame_samples,
                        speech_start: u.first_speech * self.frame_samples,
                    });
                    // Keep the tail after `split_frame` as the start of the next utterance if speech continues there.
                    let drop_n = split_frame.saturating_sub(u.probs_from).min(u.probs.len());
                    u.probs.drain(..drop_n);
                    u.probs_from = split_frame;
                    if u.last_speech >= split_frame {
                        u.first_speech = split_frame;
                        self.open = Some(u);
                    }
                }
            }
        }
        out
    }

    /// Finalizes any remaining open utterance when recording stops.
    pub fn finish(&mut self, total_samples: usize) -> Option<Segment> {
        const PAD_BEFORE_FRAMES: usize = 12;
        const PAD_AFTER_FRAMES: usize = 14;
        let u = self.open.take()?;
        let from = u.first_speech.saturating_sub(PAD_BEFORE_FRAMES).max(self.floor_frame) * self.frame_samples;
        let to = ((u.last_speech + PAD_AFTER_FRAMES) * self.frame_samples).min(total_samples);
        if to <= from {
            return None;
        }
        self.floor_frame = to / self.frame_samples;
        Some(Segment { from, to, speech_start: u.first_speech * self.frame_samples })
    }
}

/// Joins transcribed segments into one continuous word list without breaking sentences or duplicating words.
#[derive(Default)]
pub struct Text {
    pub words: Vec<Word>,
}

impl Text {
    pub fn add(&mut self, part: Vec<Word>) {
        let part: Vec<Word> = part.into_iter().filter(|x| !x.text.is_empty()).collect();
        let Some(first) = part.first() else { return };
        // If a segment ends without a terminal period and the next segment starts a new sentence, close the previous one.
        if first.text.starts_with(char::is_uppercase) && first.text != "I" && !first.text.starts_with("I'") {
            self.close();
        }
        self.words.extend(part);
    }

    pub fn close(&mut self) {
        if let Some(w) = self.words.last_mut().filter(|w| w.text.ends_with(char::is_alphanumeric)) {
            w.text.push('.');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &[&str]) -> Vec<Word> {
        t.iter().enumerate().map(|(i, t)| Word { at: i as f64, end: i as f64 + 0.5, text: t.to_string() }).collect()
    }
    fn joined(parts: &[&[&str]]) -> String {
        let mut t = Text::default();
        parts.iter().for_each(|x| t.add(w(x)));
        t.close();
        t.words.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn natural_pause_cuts_utterance_without_overlap() {
        let mut tr = UtteranceTracker::new(FRAME);
        // 30 frames silence, 100 frames speech (~3.2s), 70 frames silence (~2.2s)
        let mut probs = vec![0.05; 30];
        probs.extend(vec![0.9; 100]);
        probs.extend(vec![0.05; 70]);
        let segs = tr.push(&probs);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].speech_start, 30 * FRAME);
        assert!(segs[0].from < segs[0].speech_start);
        assert!(segs[0].to > 130 * FRAME);
        // Next speech must never overlap the first segment's `to`.
        let mut more = vec![0.9; 80];
        more.extend(vec![0.05; 70]);
        let segs2 = tr.push(&more);
        assert_eq!(segs2.len(), 1);
        assert!(segs2[0].from >= segs[0].to);
    }

    #[test]
    fn rambling_for_45_seconds_stays_one_unbroken_segment() {
        let mut tr = UtteranceTracker::new(FRAME);
        // 45s continuous speech with short 0.6s breaths (20 frames) — must NOT chop every 14s!
        let mut probs = Vec::new();
        for _ in 0..5 {
            probs.extend(vec![0.9; 260]); // ~8.3s speech
            probs.extend(vec![0.05; 20]); // ~0.64s breath
        }
        assert!(tr.push(&probs).is_empty());
        let final_seg = tr.finish(probs.len() * FRAME).unwrap();
        assert_eq!(final_seg.from, 0);
        assert!(final_seg.to > 40 * RATE);
    }

    #[test]
    fn very_long_ramble_splits_at_quiet_valley() {
        let mut tr = UtteranceTracker::new(FRAME);
        let mut probs = vec![0.9; 2600]; // ~83s speech
        probs.extend(vec![0.02; 15]); // ~0.48s quiet breath at frame 2600..2615
        probs.extend(vec![0.9; 250]); // continues past 90s
        let segs = tr.push(&probs);
        assert_eq!(segs.len(), 1);
        let split_frame = segs[0].to / FRAME;
        assert!((2598..=2617).contains(&split_frame), "expected split near valley 2600..2615, got {split_frame}");
        assert!(tr.has_open());
    }

    #[test]
    fn high_pass_removes_dc_offset_and_keeps_speech() {
        let mut hp = HighPass::default();
        // 1 kHz sine + huge 0.4 DC offset
        let mut x: Vec<f32> = (0..1600).map(|i| 0.4 + 0.2 * (i as f32 * 1000.0 * std::f32::consts::TAU / 16000.0).sin()).collect();
        hp.process(&mut x);
        let mean: f32 = x[400..].iter().sum::<f32>() / (x.len() - 400) as f32;
        let peak = x[400..].iter().fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(mean.abs() < 0.01, "DC should vanish, got mean={mean}");
        assert!(peak > 0.15, "speech tone should stay strong, got peak={peak}");
    }

    #[test]
    fn normalize_lifts_quiet_speech_and_ignores_silence() {
        let mut quiet = vec![0.05f32, -0.05, 0.02];
        normalize_speech(&mut quiet);
        assert!((quiet[0] - 0.6).abs() < 0.01); // 0.05 * 12 = 0.60 (capped at 12x)

        let mut silence = vec![0.001f32, -0.001, 0.0];
        normalize_speech(&mut silence);
        assert_eq!(silence[0], 0.001); // untouched!
    }

    #[test]
    fn empty_words_cost_nothing() {
        let want = "Hello there. Look here. Bye.";
        assert_eq!(joined(&[&["Hello", "there"], &["", "Look", "here"], &["Bye"]]), want);
        assert_eq!(joined(&[&["Hello", "there", ""], &["Look", "", "here", ""], &["Bye", ""]]), want);
        assert_eq!(joined(&[&["Hello", "there"], &[""], &["Bye"]]), "Hello there. Bye.");
        assert_eq!(joined(&[&[""], &[]]), "");
    }

    #[test]
    fn i_is_no_new_sentence() {
        assert_eq!(joined(&[&["then"], &["I", "go"], &["I'm", "here"]]), "then I go I'm here.");
    }
}
