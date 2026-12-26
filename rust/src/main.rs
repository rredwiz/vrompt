mod engine;
mod os;
mod pieces;
mod settings;
mod speech;
mod words;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let r = match a[..] {
        ["asr"] => std::process::exit(speech::run()),
        ["try", file] => speech::try_wav(file, 1.0),
        ["try", file, speed] => speech::try_wav(file, speed.parse().unwrap_or(1.0)),
        _ => Err("vrompt try voice-16k-mono.wav [speed]".into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
