//! Sound at 48 kHz stereo on the computer's steady clock, whatever device it comes from.
use std::sync::Mutex;

pub const RATE: i64 = 48_000;
const LEN: i64 = RATE * 20; // 20 s

struct Ring { data: Vec<[f32; 2]>, end: i64 }

/// The last seconds of one device. Sample 0 is the moment the recording began.
pub struct Track(Mutex<Ring>);

impl Default for Track {
    fn default() -> Self { Track(Mutex::new(Ring { data: vec![[0.0; 2]; LEN as usize], end: 0 })) }
}

impl Track {
    pub fn written(&self) -> i64 { self.0.lock().unwrap().end }

    /// Puts a packet where its time stamp says. Up to 50 ms of difference is only jitter and is joined seamlessly.
    pub fn put(&self, at: i64, sound: &[[f32; 2]]) {
        let mut r = self.0.lock().unwrap();
        let mut pos = if (at - r.end).abs() <= 2400 { r.end } else { at };
        let skip = (r.end - pos).clamp(0, sound.len() as i64);
        pos += skip;
        if skip as usize == sound.len() { return }
        for p in r.end.max(pos - LEN)..pos { r.data[(p % LEN) as usize] = [0.0; 2] }
        for (p, s) in (pos..).zip(&sound[skip as usize..]) { r.data[(p % LEN) as usize] = *s }
        r.end = pos + sound.len() as i64 - skip;
    }

    pub fn add(&self, from: i64, mix: &mut [[f32; 2]]) {
        let r = self.0.lock().unwrap();
        for (p, m) in (from..).zip(mix) {
            if p >= 0 && p < r.end && p >= r.end - LEN {
                let s = r.data[(p % LEN) as usize];
                m[0] += s[0];
                m[1] += s[1];
            }
        }
    }
}

/// 48 kHz stereo to 16 kHz mono float32, with a proper low pass.
pub struct Thinner { h: [f32; 63], past: Vec<f32> }

impl Default for Thinner {
    fn default() -> Self {
        let mut h = [0f32; 63];
        for (i, c) in h.iter_mut().enumerate() {
            let (x, fc) = (i as f64 - 31.0, 7000.0 / 48000.0);
            let s = if x == 0.0 { 2.0 * fc } else { (std::f64::consts::TAU * fc * x).sin() / (std::f64::consts::PI * x) };
            *c = (s * (0.54 - 0.46 * (std::f64::consts::TAU * i as f64 / 62.0).cos())) as f32;
        }
        let sum: f32 = h.iter().sum();
        h.iter_mut().for_each(|c| *c /= sum);
        Thinner { h, past: vec![0.0; 62] }
    }
}

impl Thinner {
    pub fn take(&mut self, sound: &[[f32; 2]]) -> Vec<f32> {
        self.past.extend(sound.iter().map(|s| (s[0] + s[1]) * 0.5));
        let out = (0..sound.len() / 3)
            .map(|k| self.h.iter().zip(&self.past[k * 3..]).map(|(a, b)| a * b).sum::<f32>().clamp(-1.0, 1.0))
            .collect();
        self.past.drain(..sound.len());
        out
    }
}

fn to16(v: f32) -> i16 { (v.clamp(-1.0, 1.0) * 32767.0) as i16 }

/// Soft ceiling, so a loud game and a loud voice together don't crackle.
pub fn soft16(v: f32) -> i16 {
    to16(if v.abs() > 0.8 { (0.8 + 0.2 * ((v.abs() - 0.8) / 0.2).tanh()) * v.signum() } else { v })
}

/// 0 is an empty bar (-55 dB), 1 a full one (-15 dB).
pub fn loudness(sound: &[[f32; 2]]) -> f32 {
    let sum: f32 = sound.iter().map(|s| ((s[0] + s[1]) * 0.5).powi(2)).sum();
    (((sum / sound.len().max(1) as f32).sqrt() + 1e-6).log10() * 20.0 + 55.0).clamp(0.0, 40.0) / 40.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packets_land_where_their_time_says() {
        let t = Track::default();
        t.put(100, &[[1.0; 2]; 480]); // jitter: joined at 0
        t.put(480, &[[2.0; 2]; 480]);
        t.put(5000, &[[3.0; 2]; 10]); // a hole stays silent
        t.put(5000, &[[9.0; 2]; 12]); // the first 10 came already
        let mut m = [[0.0; 2]; 5012];
        t.add(0, &mut m);
        assert_eq!((m[0][0], m[479][1], m[480][0], m[960][0], m[5009][0], m[5011][0]), (1.0, 1.0, 2.0, 0.0, 3.0, 9.0));
    }
    #[test]
    fn thinner_keeps_low_and_drops_high_tones() {
        let tone = |hz: f32| (0..4800).map(|i| [(i as f32 * hz * std::f32::consts::TAU / 48000.0).sin() * 0.5; 2]).collect::<Vec<_>>();
        let peak = |hz| Thinner::default().take(&tone(hz))[100..].iter().map(|v| v.abs()).fold(0f32, f32::max);
        assert!(peak(1000.0) > 0.45);
        assert!(peak(12000.0) < 0.01);
    }
}
