//! Sharp pictures from the recording, taken before the video encoder touches them.
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

/// A picture in memory: blue, green, red, unused.
#[derive(Clone)]
pub struct Image { pub w: usize, pub h: usize, pub data: Vec<u8> }

/// Writes jpgs on a quiet thread of its own.
pub struct Keeper { to: Option<Sender<(Image, PathBuf)>>, thread: Option<std::thread::JoinHandle<()>> }

pub fn save(i: &Image, file: &std::path::Path) -> Result<(), String> {
    let mut e = jpeg_encoder::Encoder::new_file(file, 92).map_err(|e| e.to_string())?;
    e.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1); // text in colour stays sharp
    e.encode(&i.data, i.w as u16, i.h as u16, jpeg_encoder::ColorType::Bgra).map_err(|e| e.to_string())
}

impl Keeper {
    pub fn new() -> Keeper {
        let (to, rx) = channel::<(Image, PathBuf)>();
        let thread = std::thread::spawn(move || {
            crate::os::quiet_thread();
            for (i, f) in rx {
                let r = f.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| e.to_string()).and_then(|_| save(&i, &f));
                if let Err(e) = r { crate::settings::log(&format!("still: {e}")) }
            }
        });
        Keeper { to: Some(to), thread: Some(thread) }
    }
    pub fn keep(&self, i: Image, file: PathBuf) { if let Some(t) = &self.to { let _ = t.send((i, file)); } }
}
impl Drop for Keeper {
    fn drop(&mut self) {
        self.to.take();
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}
