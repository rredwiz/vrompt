//! The text & structured metadata that goes on the clipboard (and into `.txt`) alongside the video and stills:
//! full spoken transcript with timestamps, plus exact metadata for every frozen/drawn screenshot so a coding agent
//! knows which image to inspect first, when it was frozen & resumed, what annotations were drawn, and what was said over it.
use crate::words::{Line, clock};
use std::path::{Path, PathBuf};

/// One "look here": a frozen/drawn screenshot or instant mark, with exact timing & metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub at: f64,
    /// When the user finished drawing & resumed live screen capture (`None` for instant marks).
    pub until: Option<f64>,
    pub still: String,
    pub drawn: bool,
    pub size: Option<(usize, usize)>,
    pub annotations: Vec<String>,
}

#[derive(Default, Clone)]
pub struct Note {
    pub lines: Vec<Line>,
    pub marks: Vec<Mark>,
    /// Seconds that have a still.
    pub stills: Vec<u64>,
}

pub fn text_file(mp4: &Path) -> PathBuf {
    mp4.with_extension("txt")
}
pub fn folder(mp4: &Path) -> PathBuf {
    mp4.with_extension("")
}
/// "0-07.jpg": the clock, as far as a file name can.
pub fn still(at: f64) -> String {
    format!("{}.jpg", clock(at).replace(':', "-"))
}

/// Finds all annotated/marked stills saved in the recording's stills folder (used by `copy_last`).
pub fn saved_marks(mp4: &Path) -> Vec<PathBuf> {
    let dir = folder(mp4);
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".jpg") && (n.contains("-drawn") || n.contains("-frozen") || n.contains("-star")))
        })
        .collect();
    out.sort();
    out.truncate(8);
    out
}

impl Mark {
    fn range(&self) -> String {
        match self.until {
            Some(u) if u > self.at + 0.5 => format!("{}–{}", clock(self.at), clock(u)),
            _ => clock(self.at),
        }
    }

    fn meta(&self) -> String {
        let mut parts = Vec::new();
        if let Some(u) = self.until {
            let secs = (u - self.at).max(0.0).round() as u64;
            if secs > 0 {
                parts.push(format!("frozen {secs}s"));
            }
        }
        if let Some((w, h)) = self.size {
            parts.push(format!("{w}x{h}"));
        }
        if !self.annotations.is_empty() {
            parts.push(self.annotations.join(", "));
        }
        parts.join(", ")
    }
}

impl Note {
    /// What was on the screen then: the newest still at that time. Without a newer one nothing had changed.
    fn seen(&self, at: f64) -> Option<u64> {
        self.stills
            .iter()
            .copied()
            .filter(|&s| s as f64 <= at + 1.0)
            .max()
            .or(self.stills.iter().copied().find(|&s| s as f64 <= at + 3.0))
    }

    /// Taken every second somebody spoke, but no line needs them.
    pub fn spare(&self) -> Vec<u64> {
        let used: Vec<u64> = self.lines.iter().filter_map(|l| self.seen(l.at)).collect();
        self.stills.iter().copied().filter(|s| !used.contains(s)).collect()
    }

    /// Whether a spoken line overlaps the interval during which the screen was frozen on one of the marks.
    fn active_mark(&self, l: &Line) -> Option<&Mark> {
        let end = l.end.max(l.at);
        self.marks.iter().find(|m| {
            m.until.is_some_and(|u| {
                // Line starts during freeze OR spans meaningfully into the freeze window.
                (l.at + 0.2 >= m.at && l.at <= u + 0.5) || (l.at <= u && end >= m.at + 0.4)
            })
        })
    }

    pub fn text(&self, mp4: &Path, seconds: f64) -> String {
        let dir = folder(mp4);
        let mut s = format!("Screen recording, {}: {}", clock(seconds), mp4.display());
        if !self.stills.is_empty() || !self.marks.is_empty() {
            s += &format!("\nStills folder: {}{}", dir.display(), std::path::MAIN_SEPARATOR);
        }
        if !self.marks.is_empty() {
            if self.marks.iter().any(|m| m.drawn) {
                s += "\nAnnotated screenshots (speaker froze the screen and drew on these while talking — inspect these first):";
            } else {
                s += "\nMarked screenshots (speaker highlighted these moments — inspect these first):";
            }
            for m in &self.marks {
                let path = dir.join(&m.still);
                let meta = m.meta();
                if meta.is_empty() {
                    s += &format!("\n  ★ {} [{}]: {}", m.range(), m.still, path.display());
                } else {
                    s += &format!("\n  ★ {} ({}) [{}]: {}", m.range(), meta, m.still, path.display());
                }
            }
        }

        let mut all: Vec<(f64, u8, String)> = self
            .marks
            .iter()
            .map(|m| {
                let action = if m.drawn {
                    "froze screen & drew on"
                } else if m.until.is_some() {
                    "froze screen on"
                } else {
                    "marked"
                };
                let extra = if m.annotations.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", m.annotations.join(", "))
                };
                (m.at, 0, format!("\n★ {} {action} [{}]{extra}", m.range(), m.still))
            })
            .collect();

        let mut last = None;
        for l in &self.lines {
            let picture = if let Some(m) = self.active_mark(l) {
                // Spoken while looking at/drawing on a frozen screenshot — tie directly to that image!
                last = None;
                format!(" [while over {}]", m.still)
            } else {
                let p = self.seen(l.at);
                let out = if p == last {
                    String::new()
                } else {
                    p.map_or(String::new(), |p| format!(" [{}]", still(p as f64)))
                };
                last = p;
                out
            };
            all.push((l.at, 1, format!("\n{} {}{picture}", clock(l.at), l.text)));
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if all.is_empty() {
            s += "\n(nothing was said)";
        }
        s + &all.into_iter().map(|x| x.2).collect::<String>()
    }

    /// Also while recording: if the computer dies, the text up to then is there.
    pub fn write(&self, mp4: &Path, seconds: f64) -> std::io::Result<String> {
        let t = self.text(mp4, seconds);
        std::fs::write(
            text_file(mp4),
            if cfg!(windows) { t.replace('\n', "\r\n") } else { t.clone() } + if cfg!(windows) { "\r\n" } else { "\n" },
        )?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn l(at: f64, t: &str) -> Line {
        Line { at, end: at + 1.0, text: t.into() }
    }

    #[test]
    fn stars_metadata_and_spoken_drawing_context() {
        let n = Note {
            lines: vec![l(1.2, "First."), l(6.0, "Look at this arrow."), l(11.4, "New one.")],
            marks: vec![Mark {
                at: 5.0,
                until: Some(10.0),
                still: "0-05-drawn.jpg".into(),
                drawn: true,
                size: Some((1920, 1080)),
                annotations: vec!["1 arrow".into(), "text: \"fix\"".into()],
            }],
            stills: vec![1, 11, 13],
        };
        let t = n.text(Path::new("a.mp4"), 14.0);
        assert!(t.contains("★ 0:05–0:10 (frozen 5s, 1920x1080, 1 arrow, text: \"fix\") [0-05-drawn.jpg]"));
        assert!(t.contains("0:01 First. [0-01.jpg]"));
        assert!(t.contains("★ 0:05–0:10 froze screen & drew on [0-05-drawn.jpg] (1 arrow, text: \"fix\")"));
        assert!(t.contains("0:06 Look at this arrow. [while over 0-05-drawn.jpg]"));
        assert!(t.contains("0:11 New one. [0-11.jpg]"));
        assert_eq!(n.spare(), [13]);
    }

    #[test]
    fn silence() {
        assert_eq!(Note::default().text(Path::new("a.mp4"), 3.0), "Screen recording, 0:03: a.mp4\n(nothing was said)");
    }
}
