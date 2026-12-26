#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod draw;
mod engine;
mod mp4;
#[cfg(windows)]
mod note;
mod os;
mod pieces;
mod settings;
mod setup;
mod sound;
mod speech;
mod still;
mod time;
#[cfg(windows)]
mod win;
mod words;

fn main() {
    os::ready();
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let r = match a[..] {
        ["asr"] => std::process::exit(speech::run()),
        ["setup"] => setup::run(),
        ["try", file] => speech::try_wav(file, 1.0),
        ["try", file, speed] => speech::try_wav(file, speed.parse().unwrap_or(1.0)),
        #[cfg(windows)]
        ["session", ref more @ ..] => std::process::exit(win::session::run(more)),
        #[cfg(windows)]
        ["copylast", ref more @ ..] => std::process::exit(win::session::copy_last(more)),
        #[cfg(windows)]
        ["--quit"] => { win::tray::quit_running(); Ok(()) }
        #[cfg(windows)]
        [] | ["--tray"] => std::process::exit(win::tray::run(a.is_empty())),
        #[cfg(windows)]
        ["try-picture", file, wav, seconds, ref more @ ..] => try_picture(file, wav, seconds.parse().unwrap_or(5.0), more),
        _ => Err("vrompt [--tray | --quit | setup | try voice-16k-mono.wav [speed]]".into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Test: a made-up picture and a wav instead of screen and microphone. No window, no sound, no clipboard.
/// More: "hevc", "60" (pictures a second), "pause" (one second of it), "still" (one in the middle), "die" (no proper end).
#[cfg(windows)]
fn try_picture(file: &str, wav: &str, seconds: f64, more: &[&str]) -> Result<(), String> {
    use std::{sync::atomic::Ordering::SeqCst, time::Duration};
    let has = |x: &str| more.contains(&x);
    let plan = win::record::Plan {
        file: file.into(), monitor: os::monitor_under_mouse(), window: None, computer_sound: false,
        codec: if has("hevc") { mp4::Codec::Hevc } else { mp4::Codec::H264 }, fps: if has("60") { 60 } else { 30 },
        voice: Some(speech::wav(wav)?.0), made: true,
    };
    let mut r = win::record::Recorder::start(plan, |_| {})?;
    let half = Duration::from_secs_f64(seconds / 2.0);
    std::thread::sleep(half);
    if has("still") { r.want(win::record::Want::Still(std::path::Path::new(file).with_extension("jpg"))) }
    if has("pause") {
        r.clock.pause(win::now());
        std::thread::sleep(Duration::from_secs(1));
        r.clock.go_on(win::now());
    }
    std::thread::sleep(half);
    if has("die") { os::leave_now() }
    let length = r.stop()?;
    println!("{length:.2} s, {} pictures, {} late, {}, {:.1} kB/s", r.state.frames.load(SeqCst), r.state.late.load(SeqCst), r.state.encoder.lock().unwrap(), std::fs::metadata(file).map_or(0, |m| m.len()) as f64 / 1000.0 / length);
    Ok(())
}
