//! The text that goes with a recording: what was said, with times, stars and the stills that belong to them.
use crate::words::{Line, clock};
use std::path::{Path, PathBuf};

/// One "look here": a still, drawn on or not.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark { pub at: f64, pub still: String, pub drawn: bool }

#[derive(Default, Clone)]
pub struct Note { pub lines: Vec<Line>, pub marks: Vec<Mark>, /** Seconds that have a still. */ pub stills: Vec<u64> }

pub fn text_file(mp4: &Path) -> PathBuf { mp4.with_extension("txt") }
pub fn folder(mp4: &Path) -> PathBuf { mp4.with_extension("") }
/// "0-07.jpg": the clock, as far as a file name can.
pub fn still(at: f64) -> String { format!("{}.jpg", clock(at).replace(':', "-")) }

impl Note {
    /// What was on the screen then: the newest still at that time. Without a newer one nothing had changed.
    fn seen(&self, at: f64) -> Option<u64> {
        self.stills.iter().copied().filter(|&s| s as f64 <= at + 1.0).max().or(self.stills.iter().copied().find(|&s| s as f64 <= at + 3.0))
    }
    /// Taken every second somebody spoke, but no line needs them.
    pub fn spare(&self) -> Vec<u64> {
        let used: Vec<u64> = self.lines.iter().filter_map(|l| self.seen(l.at)).collect();
        self.stills.iter().copied().filter(|s| !used.contains(s)).collect()
    }

    pub fn text(&self, mp4: &Path, seconds: f64) -> String {
        let mut s = format!("Screen recording, {}: {}", clock(seconds), mp4.display());
        if !self.stills.is_empty() || !self.marks.is_empty() {
            s += &format!("\nStills, named by their time: {}{}", folder(mp4).display(), std::path::MAIN_SEPARATOR);
        }
        if self.marks.iter().any(|m| m.drawn) { s += "\nLook at the stars first: the speaker drew on those pictures." }
        else if !self.marks.is_empty() { s += "\nThe stars are what the speaker marked as important." }
        let mut all: Vec<(f64, bool, String)> = self.marks.iter().map(|m| (m.at, false, format!("\n★ {} {} [{}]", clock(m.at), if m.drawn { "drawn on" } else { "marked" }, m.still))).collect();
        let mut last = None;
        for l in &self.lines {
            let p = self.seen(l.at);
            let picture = if p == last { String::new() } else { p.map_or(String::new(), |p| format!(" [{}]", still(p as f64))) };
            last = p;
            all.push((l.at, true, format!("\n{} {}{picture}", clock(l.at), l.text)));
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        if all.is_empty() { s += "\n(nothing was said)" }
        s + &all.into_iter().map(|x| x.2).collect::<String>()
    }

    /// Also while recording: if the computer dies, the text up to then is there.
    pub fn write(&self, mp4: &Path, seconds: f64) -> std::io::Result<String> {
        let t = self.text(mp4, seconds);
        std::fs::write(text_file(mp4), if cfg!(windows) { t.replace('\n', "\r\n") } else { t.clone() } + if cfg!(windows) { "\r\n" } else { "\n" })?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn l(at: f64, t: &str) -> Line { Line { at, text: t.into() } }

    #[test]
    fn stars_and_stills_stand_where_they_belong() {
        let n = Note {
            lines: vec![l(1.2, "First."), l(4.0, "Same picture."), l(9.4, "New one.")],
            marks: vec![Mark { at: 5.0, still: "0-05-drawn.jpg".into(), drawn: true }],
            stills: vec![1, 9, 11],
        };
        let t = n.text(Path::new("a.mp4"), 12.0);
        assert_eq!(t.lines().skip(3).collect::<Vec<_>>(), ["0:01 First. [0-01.jpg]", "0:04 Same picture.", "★ 0:05 drawn on [0-05-drawn.jpg]", "0:09 New one. [0-09.jpg]"]);
        assert_eq!(n.spare(), [11]);
    }
    #[test]
    fn silence() {
        assert_eq!(Note::default().text(Path::new("a.mp4"), 3.0), "Screen recording, 0:03: a.mp4\n(nothing was said)");
    }
}
