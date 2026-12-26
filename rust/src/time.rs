//! The recording's own clock: it stands still while paused, so picture, sound and text stay together.
use std::sync::Mutex;

/// All times here are in 100 ns, on the computer's steady clock.
pub struct Clock {
    pub born: i64,
    /// Pauses: from, and until (i64::MAX while it lasts).
    pauses: Mutex<Vec<(i64, i64)>>,
}

impl Clock {
    pub fn new(born: i64) -> Self {
        Clock { born, pauses: Mutex::default() }
    }
    pub fn pause(&self, now: i64) -> bool {
        let mut p = self.pauses.lock().unwrap();
        let running = p.last().is_none_or(|x| x.1 != i64::MAX);
        if running { p.push((now, i64::MAX)) }
        running
    }
    pub fn go_on(&self, now: i64) -> bool {
        let mut p = self.pauses.lock().unwrap();
        match p.last_mut() {
            Some(x) if x.1 == i64::MAX => { x.1 = now; true }
            _ => false,
        }
    }
    pub fn paused(&self) -> bool {
        self.pauses.lock().unwrap().last().is_some_and(|x| x.1 == i64::MAX)
    }
    /// How far the recording is at that moment.
    pub fn at(&self, now: i64) -> i64 {
        let out: i64 = self.pauses.lock().unwrap().iter().map(|&(a, b)| (b.min(now) - a).max(0)).sum();
        (now - self.born - out).max(0)
    }
    /// The moment that stands at that place in the recording.
    pub fn when(&self, at: i64) -> i64 {
        let mut now = self.born + at;
        for &(a, b) in self.pauses.lock().unwrap().iter() {
            if now < a || b == i64::MAX { break }
            now += b - a;
        }
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pauses_are_cut_out() {
        let c = Clock::new(100);
        assert_eq!(c.at(150), 50);
        assert!(c.pause(200) && !c.pause(210));
        assert_eq!((c.at(260), c.paused()), (100, true));
        assert!(c.go_on(300) && !c.go_on(310));
        assert_eq!((c.at(300), c.at(350)), (100, 150));
        assert_eq!((c.when(50), c.when(99), c.when(100), c.when(150)), (150, 199, 300, 350));
        c.pause(400);
        c.go_on(500);
        assert_eq!((c.at(520), c.when(220)), (220, 520));
    }
}
