//! From words with times to one tidy line per sentence.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub at: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub at: f64,
    pub text: String,
}

const FILLERS: [&str; 14] = ["um", "uh", "uhm", "umm", "uhh", "er", "erm", "hmm", "hm", "mm", "mhm", "ah", "uhhuh", "mmhmm"];
/// "that that", "had had", "no no" and "very very" can be meant.
const MEANT_TWICE: [&str; 9] = ["that", "had", "no", "very", "really", "so", "bye", "yeah", "ha"];
const SHORT_FORMS: [&str; 7] = ["e.g.", "i.e.", "etc.", "vs.", "mr.", "mrs.", "dr."];

fn bare(w: &str) -> String {
    w.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect()
}

fn ends(w: &str) -> bool {
    w.trim_end_matches(['"', '\'', ')', ']']).ends_with(['.', '?', '!']) && !SHORT_FORMS.contains(&w.to_lowercase().as_str())
}

fn is_capital(w: &str) -> bool {
    w.chars().next().is_some_and(char::is_uppercase)
}

fn capitalised(w: &str) -> String {
    let mut c = w.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// Takes out ums and words said twice by accident ("look at look at"). "Over here, over here" stays: that comma is meant.
pub fn clean(words: &[Word]) -> Vec<Word> {
    let mut w: Vec<Word> = Vec::with_capacity(words.len());
    let mut capital = false;
    for x in words.iter().filter(|x| !x.text.is_empty()) {
        if FILLERS.contains(&bare(&x.text).as_str()) {
            // Its full stop still ends the sentence before it; a capital at the start moves to the next word.
            capital |= is_capital(&x.text);
            if let Some(last) = w.last_mut().filter(|l| ends(&x.text) && !ends(&l.text)) {
                last.text = format!("{}{}", last.text.trim_end_matches(','), x.text.chars().last().unwrap());
            }
            continue;
        }
        let text = if capital { capitalised(&x.text) } else { x.text.clone() };
        w.push(Word { text, ..x.clone() });
        capital = false;
    }
    for n in (1..=4).rev() {
        let mut i = 0;
        while i + 2 * n <= w.len() {
            let twice = (0..n).all(|k| {
                let a = bare(&w[i + k].text);
                a == bare(&w[i + n + k].text) && a == w[i + k].text.to_lowercase()
            });
            if !twice || (n == 1 && MEANT_TWICE.contains(&bare(&w[i].text).as_str())) {
                i += 1;
                continue;
            }
            let up = is_capital(&w[i].text);
            w.drain(i..i + n);
            if up {
                w[i].text = capitalised(&w[i].text);
            }
        }
    }
    w
}

pub fn lines(words: &[Word]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let (mut end, mut count, mut closed) = (0.0, 0, true);
    for w in clean(words) {
        // A new sentence, or such a long pause that its time would mislead. One or two words ("Yeah.") join what follows.
        let pause = w.at - end;
        let fresh = count == 0 || (closed && (count > 2 || pause > 1.5)) || pause > 4.0;
        closed = ends(&w.text);
        end = w.end;
        if fresh {
            out.push(Line { at: w.at, text: w.text });
            count = 1;
        } else {
            let l = out.last_mut().unwrap();
            l.text.push(' ');
            l.text.push_str(&w.text);
            count += 1;
        }
    }
    out
}

/// Joins sentence pieces ("▁art", "ifact") to words.
pub fn from_tokens(at: f64, tokens: &[String], times: &[f32]) -> Vec<Word> {
    let mut l: Vec<Word> = Vec::new();
    for (t, &time) in tokens.iter().zip(times) {
        let (t, a) = (t.replace('▁', " "), at + time as f64);
        match l.last_mut() {
            Some(last) if !t.starts_with(' ') => {
                last.text.push_str(&t);
                last.end = a + 0.1;
            }
            _ => l.push(Word { at: a, end: a + 0.1, text: t.trim().into() }),
        }
    }
    l.retain(|x| !x.text.is_empty());
    l
}

/// "4:07", "1:02:03": the same clock in the pill, in the video and in the text.
pub fn clock(seconds: f64) -> String {
    let t = seconds.max(0.0) as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(s: &str) -> Vec<Word> {
        s.split(' ').enumerate().map(|(i, t)| Word { at: i as f64 * 0.3, end: i as f64 * 0.3 + 0.2, text: t.into() }).collect()
    }
    fn text(w: &[Word]) -> String {
        w.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn takes_out_fillers_and_keeps_the_sentence() {
        assert_eq!(text(&clean(&said("Um, look at this, uh. And that"))), "Look at this. And that");
    }
    #[test]
    fn takes_out_words_said_twice_by_accident() {
        assert_eq!(text(&clean(&said("Look at look at the the door"))), "Look at the door");
        assert_eq!(text(&clean(&said("over here, over here"))), "over here, over here");
        assert_eq!(text(&clean(&said("no no it is very very big"))), "no no it is very very big");
    }
    #[test]
    fn empty_words_never_hurt() {
        assert_eq!(text(&clean(&said(" a  b "))), "a b");
        assert!(lines(&[Word { at: 0.0, end: 0.0, text: String::new() }]).is_empty());
        assert!(lines(&[]).is_empty());
    }
    #[test]
    fn one_line_per_sentence() {
        let l = lines(&said("The door is red. Yeah. It is e.g. too small"));
        assert_eq!(l.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["The door is red.", "Yeah. It is e.g. too small"]);
    }
    #[test]
    fn tokens_become_words() {
        let t = ["▁", "▁art", "ifact", "▁here"].map(String::from);
        assert_eq!(text(&from_tokens(1.0, &t, &[0.0, 0.1, 0.2, 0.3])), "artifact here");
    }
    #[test]
    fn clocks() {
        assert_eq!((clock(7.9), clock(247.0), clock(3723.0)), ("0:07".into(), "4:07".into(), "1:02:03".into()));
    }
}
