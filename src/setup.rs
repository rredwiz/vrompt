//! `vrompt setup`: fetches the speech models and the engine from their official places, checks them, and lets the graphics
//! card get ready. What is there already stays. This is the only time the program uses the internet.
use crate::settings::speech_home;
use crate::speech::gguf;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

type R<T> = Result<T, String>;
const SHERPA: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const PARAKEET: &str = "https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf";

fn engine() -> R<(&'static str, &'static str)> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => ("win32-x64-cpu-vulkan", "bcd2bbfd93ea881e388c49965fc43f89d003d25d03bb1de6c1965e9d8119502c"),
        ("macos", "aarch64") => ("darwin-arm64-metal", "d55dee6c7b9fcf7e3389476c85e3d3bc127b3dcdbae6ea8fef2a2b5415060052"),
        ("macos", "x86_64") => ("darwin-x64-cpu", "8caf150b304cebb019657bc54117341d40e04160a5487568f400d4934708d413"),
        (os, arch) => return Err(format!("there is no engine for {os} on {arch}")),
    })
}

fn sum(file: &Path) -> R<String> {
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    std::io::copy(&mut f, &mut h).map_err(|e| e.to_string())?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn tool(c: &mut Command) -> R<()> {
    let s = c.status().map_err(|e| format!("{:?}: {e}", c.get_program()))?;
    if s.success() { Ok(()) } else { Err(format!("{:?} failed", c.get_program())) }
}

/// Fetches one file into `dir`; anything but exactly that file is refused.
fn get(dir: &Path, url: &str, want: &str) -> R<PathBuf> {
    let name = url.rsplit('/').next().unwrap_or("file");
    let file = dir.join(name);
    println!("fetching {name}");
    tool(Command::new("curl").args(["-fL", "--retry", "3", "--progress-bar", "-o"]).arg(&file).arg(url))?;
    if sum(&file)? != want { return Err(format!("{name} is not the file it should be")) }
    Ok(file)
}

/// Every file with that ending or name, wherever it lies in the archive.
fn unpack(archive: &Path, to: &Path, wanted: impl Fn(&str) -> bool) -> R<()> {
    let out = archive.with_extension("d");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // Windows has its own tar, which knows bz2; the one from Git does not take Windows paths.
    let tar = if cfg!(windows) { PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe") } else { "tar".into() };
    tool(Command::new(tar).arg("-xf").arg(archive).arg("-C").arg(&out))?;
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut open = vec![out];
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(d).map_err(|e| e.to_string())?.flatten() {
            let (p, n) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if p.is_dir() { open.push(p) } else if wanted(&n) { std::fs::copy(&p, to.join(n)).map_err(|e| e.to_string())?; }
        }
    }
    Ok(())
}

pub fn run() -> R<()> {
    let home = speech_home();
    let models = home.join("models");
    println!("models and engine: {}", home.display());
    let tmp = home.join("download");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let onnx = |n: &str| n.ends_with(".onnx") || n == "tokens.txt";
    let (name, want) = engine()?;
    if !home.join("engine").join(crate::engine::Engine::library()).exists() {
        let a = get(&tmp, &format!("https://registry.npmjs.org/@transcribe-cpp/{name}/-/{name}-0.6.0.tgz"), want)?;
        unpack(&a, &home.join("engine"), |n| n.ends_with(".dll") || n.ends_with(".dylib"))?;
        unpack(&a, &home.join("engine/licenses"), |n| n.starts_with("LICENSE"))?;
    }
    if !models.join("silero_vad.onnx").exists() {
        let f = get(&tmp, &format!("{SHERPA}/silero_vad.onnx"), "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6")?;
        std::fs::create_dir_all(&models).and_then(|_| std::fs::copy(f, models.join("silero_vad.onnx"))).map_err(|e| e.to_string())?;
    }
    for (dir, file, want) in [
        ("live-480ms", "sherpa-onnx-nemo-streaming-fast-conformer-transducer-en-480ms-int8.tar.bz2", "da93061cbf7b708b6b65976f70b29f519be29df750d8cdcabf98c65645930f13"),
        ("final", "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2", "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b"),
    ] {
        if !models.join(dir).join("tokens.txt").exists() { unpack(&get(&tmp, &format!("{SHERPA}/{file}"), want)?, &models.join(dir), onnx)? }
    }
    let good = gguf(&home);
    if !std::fs::metadata(&good).is_ok_and(|m| m.len() == crate::speech::GGUF_SIZE) {
        let f = get(&tmp, PARAKEET, "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795")?;
        std::fs::create_dir_all(good.parent().unwrap()).and_then(|_| std::fs::rename(f, &good)).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&tmp); // only what was fetched just now
    println!("getting the graphics card ready, this takes up to a minute the first time");
    println!("ready: {}", crate::speech::warm_up()?);
    Ok(())
}
