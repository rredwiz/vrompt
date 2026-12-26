//! Writes an mp4 that plays at any moment, also when the power goes: every second becomes a finished fragment. At the end the
//! ordinary index is added and all fragments are declared plain data (16 bytes change), so any player sees a normal mp4.
use std::fs::File;
use std::io::{Result, Seek, SeekFrom, Write};
use std::path::Path;

/// Ticks a second: 90 kHz for the picture, samples for the sound.
pub const VIDEO: u32 = 90_000;
pub const SOUND: u32 = 48_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Codec { H264, Hevc }

struct Sample { size: u32, dur: u32, key: bool }

#[derive(Default)]
struct Track {
    samples: Vec<Sample>,
    /// Where each run of samples begins in the file, and its first sample.
    chunks: Vec<(u64, u32)>,
    /// Not yet written.
    data: Vec<u8>,
    first: usize,
    /// When the first unwritten sample begins.
    start: u64,
    end: u64,
}

pub struct Writer {
    file: File,
    pos: u64,
    codec: Codec,
    size: (u16, u16),
    config: Option<Vec<u8>>,
    held: Option<(u64, Vec<u8>, bool)>,
    video: Track,
    sound: Track,
    parts: u32,
    synced: std::time::Instant,
}

fn atom(name: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut b = vec![0; 4];
    b.extend(name);
    body(&mut b);
    let n = (b.len() as u32).to_be_bytes();
    b[..4].copy_from_slice(&n);
    b
}
macro_rules! put { ($b:expr, $($x:expr),+ $(,)?) => {{ $( $b.extend(($x).to_be_bytes()); )+ }} }

const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
const MDAT_AT: u64 = 32; // after ftyp

/// The units of an access unit in "start code" form, without the codes.
#[cfg(any(windows, test))]
fn units(b: &[u8]) -> Vec<&[u8]> {
    let mut at: Vec<(usize, usize)> = Vec::new(); // code begins, unit begins
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i + 2] > 1 { i += 3 } else if b[i..i + 3] == [0, 0, 1] {
            at.push((if i > 0 && b[i - 1] == 0 { i - 1 } else { i }, i + 3));
            i += 3
        } else { i += 1 }
    }
    (0..at.len()).map(|k| &b[at[k].1..at.get(k + 1).map_or(b.len(), |n| n.0)]).filter(|u| !u.is_empty()).collect()
}

/// The same from the form Apple's encoder gives: every unit behind its length, 4 bytes.
#[cfg(any(target_os = "macos", test))]
pub fn measured(mut b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while let Some((n, rest)) = b.split_first_chunk() {
        let (u, next) = rest.split_at((u32::from_be_bytes(*n) as usize).min(rest.len()));
        if !u.is_empty() { out.push(u) }
        b = next;
    }
    out
}

impl Codec {
    fn kind(self, u: &[u8]) -> u8 { if self == Codec::H264 { u[0] & 31 } else { u[0] >> 1 & 63 } }
    fn is_setup(self, u: &[u8]) -> bool {
        let k = self.kind(u);
        if self == Codec::H264 { matches!(k, 7..=9) } else { matches!(k, 32..=35) }
    }
    fn is_key(self, u: &[u8]) -> bool {
        let k = self.kind(u);
        if self == Codec::H264 { k == 5 } else { matches!(k, 16..=21) }
    }

    /// avcC or hvcC from the parameter sets.
    fn config(self, us: &[&[u8]]) -> Option<Vec<u8>> {
        let of = |k: u8| us.iter().copied().filter(|u| self.kind(u) == k).collect::<Vec<_>>();
        if self == Codec::H264 {
            let (s, p) = (of(7), of(8));
            let (s, p) = (*s.first()?, *p.first()?);
            return Some(atom(b"avcC", |b| {
                b.extend([1, s[1], s[2], s[3], 0xFF, 0xE1]);
                put!(b, s.len() as u16);
                b.extend(s);
                b.push(1);
                put!(b, p.len() as u16);
                b.extend(p);
                if s[1] >= 100 { b.extend([0xFD, 0xF8, 0xF8, 0]) } // 4:2:0, 8 bit
            }));
        }
        let (v, s, p) = (of(32), of(33), of(34));
        // The profile stands at a fixed place; bytes the coder put in against false start codes have to go first.
        let mut raw = Vec::new();
        for &x in *s.first()? {
            if x == 3 && raw.ends_with(&[0, 0]) { continue }
            raw.push(x);
        }
        let profile = raw.get(3..15)?;
        if v.is_empty() || p.is_empty() { return None }
        Some(atom(b"hvcC", |b| {
            b.push(1);
            b.extend(profile);
            b.extend([0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, 0x0F, 3]);
            for (k, set) in [(32, v), (33, s), (34, p)] {
                b.push(0x80 | k);
                put!(b, set.len() as u16);
                for u in set { put!(b, u.len() as u16); b.extend(u) }
            }
        }))
    }
}

impl Track {
    fn add(&mut self, data: &[u8], dur: u32, key: bool) {
        self.samples.push(Sample { size: data.len() as u32, dur, key });
        self.data.extend(data);
        self.end += dur as u64;
    }
    fn traf(&self, id: u32, offset: usize) -> Vec<u8> {
        atom(b"traf", |b| {
            b.extend(atom(b"tfhd", |b| put!(b, 0x020000u32, id))); // offsets count from the moof
            b.extend(atom(b"tfdt", |b| put!(b, 1u32 << 24, self.start)));
            b.extend(atom(b"trun", |b| {
                let s = &self.samples[self.first..];
                put!(b, 0x000701u32, s.len() as u32, offset as u32);
                for x in s { put!(b, x.dur, x.size, if x.key { 0x0200_0000u32 } else { 0x0101_0000 }) }
            }));
        })
    }
    fn table(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for s in &self.samples {
            match runs.last_mut() { Some(r) if r.1 == s.dur => r.0 += 1, _ => runs.push((1, s.dur)) }
        }
        out.extend(atom(b"stts", |b| { put!(b, 0u32, runs.len() as u32); for (n, d) in &runs { put!(b, *n, *d) } }));
        if self.samples.iter().any(|s| !s.key) {
            let keys: Vec<u32> = (1..).zip(&self.samples).filter(|x| x.1.key).map(|x| x.0).collect();
            out.extend(atom(b"stss", |b| { put!(b, 0u32, keys.len() as u32); for k in &keys { put!(b, *k) } }));
        }
        let mut per: Vec<(u32, u32)> = Vec::new();
        for (i, c) in self.chunks.iter().enumerate() {
            let n = self.chunks.get(i + 1).map_or(self.samples.len() as u32, |x| x.1) - c.1;
            if per.last().is_none_or(|p| p.1 != n) { per.push((i as u32 + 1, n)) }
        }
        out.extend(atom(b"stsc", |b| { put!(b, 0u32, per.len() as u32); for (i, n) in &per { put!(b, *i, *n, 1u32) } }));
        out.extend(atom(b"stsz", |b| { put!(b, 0u32, 0u32, self.samples.len() as u32); for s in &self.samples { put!(b, s.size) } }));
        out.extend(atom(b"co64", |b| { put!(b, 0u32, self.chunks.len() as u32); for c in &self.chunks { put!(b, c.0) } }));
        out
    }
}

impl Writer {
    pub fn create(file: &Path, codec: Codec, w: u32, h: u32) -> Result<Writer> {
        let mut f = File::create_new(file)?;
        let head = atom(b"ftyp", |b| { b.extend(b"isom"); put!(b, 0x200u32); b.extend(b"isomiso5iso6mp41") });
        debug_assert_eq!(head.len() as u64, MDAT_AT);
        f.write_all(&head)?;
        f.write_all(&atom(b"free", |b| b.extend([0; 8])))?;
        Ok(Writer { file: f, pos: MDAT_AT + 16, codec, size: (w as u16, h as u16), config: None, held: None, video: Track::default(), sound: Track::default(), parts: 0, synced: std::time::Instant::now() })
    }

    /// One picture as the encoder gives it (with start codes), at its time in 1/90000 s. It lasts until the next one comes.
    #[cfg(any(windows, test))]
    pub fn picture(&mut self, at: u64, data: &[u8]) -> Result<()> { self.picture_units(at, &units(data)) }

    /// The same, already taken apart. A full picture brings its setup units along.
    pub fn picture_units(&mut self, at: u64, us: &[&[u8]]) -> Result<()> {
        if self.config.is_none() {
            self.config = self.codec.config(us);
            if self.config.is_none() { return Ok(()) } // nothing can show a picture before the setup
        }
        let key = us.iter().any(|u| self.codec.is_key(u));
        let mut b = Vec::with_capacity(us.iter().map(|u| u.len() + 4).sum());
        for u in us.iter().filter(|u| !self.codec.is_setup(u)) { put!(b, u.len() as u32); b.extend(*u) }
        self.release(at);
        self.held = Some((at.max(self.video.end), b, key));
        if self.video.end - self.video.start >= VIDEO as u64 { self.flush()? }
        Ok(())
    }

    fn release(&mut self, until: u64) {
        if let Some((at, b, key)) = self.held.take() {
            self.video.add(&b, until.saturating_sub(at).max(1) as u32, key);
        }
    }

    /// One AAC frame, 1024 samples.
    pub fn sound(&mut self, data: &[u8]) {
        self.sound.add(data, 1024, true);
    }

    fn flush(&mut self) -> Result<()> {
        let Some(config) = &self.config else { return Ok(()) };
        if self.parts == 0 {
            let m = self.moov(config, true);
            self.file.write_all(&m)?;
            self.pos += m.len() as u64;
        }
        if self.video.data.is_empty() && self.sound.data.is_empty() { return Ok(()) }
        self.parts += 1;
        let n = self.parts;
        let head = |offset: usize| atom(b"moof", |b| {
            b.extend(atom(b"mfhd", |b| put!(b, 0u32, n)));
            if !self.video.data.is_empty() { b.extend(self.video.traf(1, offset)) }
            if !self.sound.data.is_empty() { b.extend(self.sound.traf(2, offset + self.video.data.len())) }
        });
        let len = head(0).len();
        let mut out = head(len + 8);
        put!(out, (8 + self.video.data.len() + self.sound.data.len()) as u32);
        out.extend(b"mdat");
        for t in [&mut self.video, &mut self.sound] {
            if t.data.is_empty() { continue }
            t.chunks.push((self.pos + out.len() as u64, t.first as u32));
            out.append(&mut t.data);
            (t.first, t.start) = (t.samples.len(), t.end);
        }
        self.file.write_all(&out)?;
        self.pos += out.len() as u64;
        if self.synced.elapsed().as_secs() >= 5 {
            self.synced = std::time::Instant::now();
            self.file.sync_data()?; // now it survives a power cut too
        }
        Ok(())
    }

    fn moov(&self, config: &[u8], open: bool) -> Vec<u8> {
        let ms = |t: &Track, scale: u32| if open { 0 } else { (t.end * 1000 / scale as u64) as u32 };
        let (w, h) = self.size;
        let trak = |id: u32, t: &Track, scale: u32, sound: bool| atom(b"trak", |b| {
            b.extend(atom(b"tkhd", |b| {
                put!(b, 3u32, 0u32, 0u32, id, 0u32, ms(t, scale), 0u64, 0u32, if sound { 0x0100_0000u32 } else { 0 });
                for m in MATRIX { put!(b, m) }
                put!(b, if sound { 0 } else { (w as u32) << 16 }, if sound { 0 } else { (h as u32) << 16 });
            }));
            b.extend(atom(b"mdia", |b| {
                b.extend(atom(b"mdhd", |b| put!(b, 1u32 << 24, 0u64, 0u64, scale, if open { 0 } else { t.end }, 0x55C4_0000u32)));
                b.extend(atom(b"hdlr", |b| { put!(b, 0u64); b.extend(if sound { b"soun" } else { b"vide" }); b.extend([0; 13]) }));
                b.extend(atom(b"minf", |b| {
                    b.extend(if sound { atom(b"smhd", |b| put!(b, 0u64)) } else { atom(b"vmhd", |b| put!(b, 1u32, 0u64)) });
                    b.extend(atom(b"dinf", |b| b.extend(atom(b"dref", |b| { put!(b, 0u32, 1u32); b.extend(atom(b"url ", |b| put!(b, 1u32))) }))));
                    b.extend(atom(b"stbl", |b| {
                        b.extend(atom(b"stsd", |b| { put!(b, 0u32, 1u32); b.extend(if sound { aac() } else { self.picture_entry(config) }) }));
                        b.extend(if open { Track::default().table() } else { t.table() });
                    }));
                }));
            }));
        });
        atom(b"moov", |b| {
            b.extend(atom(b"mvhd", |b| {
                put!(b, 0u32, 0u32, 0u32, 1000u32, ms(&self.video, VIDEO).max(ms(&self.sound, SOUND)), 0x10000u32, 0x0100_0000u32, 0u64);
                for m in MATRIX { put!(b, m) }
                b.extend([0; 24]);
                put!(b, 3u32);
            }));
            b.extend(trak(1, &self.video, VIDEO, false));
            b.extend(trak(2, &self.sound, SOUND, true));
            if open { b.extend(atom(b"mvex", |b| for id in [1u32, 2] { b.extend(atom(b"trex", |b| put!(b, 0u32, id, 1u32, 0u32, 0u32, 0u32))) })) }
        })
    }

    fn picture_entry(&self, config: &[u8]) -> Vec<u8> {
        atom(if self.codec == Codec::H264 { b"avc1" } else { b"hvc1" }, |b| {
            put!(b, 0u32, 1u32, 0u64, 0u64, self.size.0, self.size.1, 0x48_0000u32, 0x48_0000u32, 0u32, 1u16);
            b.extend([0; 32]);
            put!(b, 0x18u16, 0xFFFFu16);
            b.extend(config);
            b.extend(atom(b"colr", |b| { b.extend(b"nclx"); put!(b, 1u16, 1u16, 1u16); b.push(0) })); // BT.709
        })
    }

    /// `end`: how long the recording is, in 1/90000 s.
    pub fn finish(mut self, end: u64) -> Result<()> {
        self.release(end);
        self.flush()?;
        let Some(config) = &self.config else { return Ok(()) };
        // First the index, then the 16 bytes that hide the fragments. In between it is still a valid fragmented file.
        let m = self.moov(config, false);
        self.file.write_all(&m)?;
        self.file.sync_data()?;
        self.file.seek(SeekFrom::Start(MDAT_AT))?;
        let mut head = Vec::new();
        put!(head, 1u32);
        head.extend(b"mdat");
        put!(head, self.pos - MDAT_AT);
        self.file.write_all(&head)?;
        self.file.sync_data()
    }
}

/// AAC-LC, 48 kHz, stereo.
fn aac() -> Vec<u8> {
    atom(b"mp4a", |b| {
        put!(b, 0u32, 1u32, 0u64, 2u16, 16u16, 0u32, SOUND << 16);
        b.extend(atom(b"esds", |b| {
            put!(b, 0u32);
            b.extend([3, 25, 0, 2, 0, 4, 17, 0x40, 0x15, 0, 0, 0]);
            put!(b, 96_000u32, 96_000u32);
            b.extend([5, 2, 0x11, 0x90, 6, 1, 2]);
        }));
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: [u8; 8] = [0x67, 100, 0, 40, 0xAC, 1, 2, 3];
    fn frame(key: bool, n: usize) -> Vec<u8> {
        let mut b = Vec::new();
        if key { b.extend([0, 0, 0, 1]); b.extend(SPS); b.extend([0, 0, 0, 1, 0x68, 9, 9]) }
        b.extend([0, 0, 1, if key { 0x65 } else { 0x41 }]);
        b.extend(vec![7u8; n]);
        b
    }
    fn boxes(b: &[u8]) -> Vec<(String, usize)> {
        let (mut o, mut l) = (0, vec![]);
        while o + 8 <= b.len() {
            let mut n = u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) as usize;
            if n == 1 { n = u64::from_be_bytes(b[o + 8..o + 16].try_into().unwrap()) as usize }
            l.push((String::from_utf8_lossy(&b[o + 4..o + 8]).into(), n));
            o += n;
        }
        assert_eq!(o, b.len(), "the boxes fill the file exactly: {l:?}");
        l
    }
    fn write(name: &str, finish: bool) -> Vec<u8> {
        let p = std::env::temp_dir().join(format!("vrompt-{}-{name}.mp4", std::process::id()));
        let mut w = Writer::create(&p, Codec::H264, 640, 360).unwrap();
        for i in 0..90 {
            w.picture(i * 3000, &frame(i == 0, 50 + i as usize)).unwrap();
            w.sound(&[1; 40]);
        }
        if finish { w.finish(90 * 3000).unwrap() } else { drop(w) }
        let b = std::fs::read(&p).unwrap();
        std::fs::remove_file(p).unwrap();
        b
    }

    #[test]
    fn cut_off_it_is_a_complete_fragmented_file() {
        let names: Vec<String> = boxes(&write("cut", false)).into_iter().map(|x| x.0).collect();
        assert_eq!(names[..5], ["ftyp", "free", "moov", "moof", "mdat"]);
        assert!(names.len() >= 7);
    }
    #[test]
    fn finished_it_is_an_ordinary_mp4() {
        let names: Vec<String> = boxes(&write("done", true)).into_iter().map(|x| x.0).collect();
        assert_eq!(names, ["ftyp", "mdat", "moov"]);
    }
    #[test]
    fn units_are_split_at_both_kinds_of_start_code() {
        let f = frame(true, 3);
        let u = units(&f);
        assert_eq!(u.iter().map(|x| x[0]).collect::<Vec<_>>(), [0x67, 0x68, 0x65]);
        assert_eq!(u[0], SPS);
        // A code right behind a large byte, at every offset.
        for n in 0..4 {
            let mut b = vec![0, 0, 1, 0x65];
            b.extend(vec![200; n]);
            b.extend([0, 0, 1, 0x41, 5]);
            assert_eq!(units(&b).len(), 2, "{n}");
        }
    }
    #[test]
    fn units_behind_their_length() {
        assert_eq!(measured(&[0, 0, 0, 2, 0x65, 7, 0, 0, 0, 0, 0, 0, 0, 1, 0x41]), [&[0x65u8, 7][..], &[0x41]]);
        assert_eq!(measured(&[0, 0, 0, 9, 0x65, 7]), [&[0x65u8, 7][..]]); // cut short: what is there
        assert!(measured(&[0, 0]).is_empty());
    }
}
