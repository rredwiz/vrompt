//! Phrases (voice between two pauses) are put together to pieces of up to 15 s: enough around a word to understand it, and not
//! so much that the model starts to skip. A piece is ready as soon as nothing can join it any more, so the good model works
//! while you are still talking. A piece that goes wrong costs only itself.
use crate::words::Word;

pub const RATE: usize = 16000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Phrase {
    pub from: usize,
    pub to: usize,
}

/// `from` and `to` have a little room around the voice, but never reach into the neighbour's words.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub from: usize,
    pub to: usize,
    pub phrases: Vec<Phrase>,
}

impl Piece {
    pub fn at(&self) -> f64 {
        self.phrases[0].from as f64 / RATE as f64
    }
}

#[derive(Default)]
pub struct Cutter {
    open: Vec<Phrase>,
    before: usize,
}

impl Cutter {
    pub fn add(&mut self, p: Phrase) -> Option<Piece> {
        let joins = match (self.open.first(), self.open.last()) {
            (Some(a), Some(z)) => p.to - a.from <= 15 * RATE && p.from <= z.to + RATE,
            _ => true,
        };
        let done = if joins { None } else { self.close() };
        self.open.push(p);
        done
    }

    /// Nobody speaks at sample `now`: after a good second nothing can join the last phrase.
    pub fn quiet(&mut self, now: usize) -> Option<Piece> {
        if self.open.last()?.to + RATE * 7 / 5 < now { self.close() } else { None }
    }

    pub fn close(&mut self) -> Option<Piece> {
        let phrases = std::mem::take(&mut self.open);
        let (a, z) = (*phrases.first()?, *phrases.last()?);
        let from = a.from.saturating_sub(6400).max(self.before);
        self.before = z.to;
        Some(Piece { from, to: z.to + 4800, phrases })
    }
}

/// The models name a word a little late. Where a phrase begins is known much better, from the voice itself, and that is the
/// time a line gets; so the text and the clock in the video agree.
pub fn on_time(words: Vec<Word>, phrases: &[Phrase], late: f64) -> Vec<Word> {
    let mut l: Vec<Word> = words.iter().map(|x| Word { at: (x.at - late).max(0.0), end: (x.end - late).max(0.0), text: x.text.clone() }).collect();
    for p in phrases {
        let begin = p.from as f64 / RATE as f64;
        if let Some(i) = words.iter().position(|x| x.at >= begin).filter(|&i| words[i].at < begin + 1.2) {
            l[i].at = begin;
            l[i].end = l[i].end.max(begin);
        }
    }
    l
}

/// Joins what was heard in the pieces to one text.
#[derive(Default)]
pub struct Text {
    pub words: Vec<Word>,
}

impl Text {
    pub fn add(&mut self, part: Vec<Word>) {
        let part: Vec<Word> = part.into_iter().filter(|x| !x.text.is_empty()).collect();
        let Some(first) = part.first() else { return };
        // A piece often comes without its last full stop. A capital after the pause says that there was one.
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

    fn p(a: f64, b: f64) -> Phrase {
        Phrase { from: (a * RATE as f64) as usize, to: (b * RATE as f64) as usize }
    }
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
    fn close_phrases_join_and_long_ones_do_not() {
        let mut c = Cutter::default();
        assert_eq!(c.add(p(1.0, 4.0)), None);
        assert_eq!(c.add(p(4.6, 9.0)), None);
        let first = c.add(p(9.5, 17.0)).unwrap(); // 16 s together: too long
        assert_eq!(first.phrases.len(), 2);
        assert_eq!((first.from, first.to), (9600, 9 * RATE + 4800));
        let second = c.add(p(19.0, 20.0)).unwrap(); // a pause of 2 s
        assert_eq!(second.from, (9.5 * RATE as f64) as usize - 6400);
        assert!(second.from >= first.phrases[1].to);
        assert_eq!(c.quiet(21 * RATE), None);
        assert!(c.quiet(22 * RATE).is_some());
        assert_eq!(c.close(), None);
    }
    #[test]
    fn a_piece_never_reaches_into_the_one_before() {
        let mut c = Cutter::default();
        c.add(p(0.0, 14.0));
        c.add(p(14.1, 20.0));
        assert_eq!(c.close().unwrap().from, 14 * RATE);
    }
    /// What Parakeet did in long recordings: a word with no text, first, last, in the middle or alone.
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
    #[test]
    fn a_line_starts_where_the_voice_starts() {
        let l = on_time(vec![Word { at: 2.5, end: 2.8, text: "Hi".into() }], &[p(2.1, 3.0)], 0.3);
        assert_eq!(l[0].at, p(2.1, 3.0).from as f64 / RATE as f64);
    }
}
