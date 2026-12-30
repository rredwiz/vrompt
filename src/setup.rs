//! `vrompt setup`: fetches transcribe.cpp 0.6.0, Parakeet Unified EN 0.6B, and Silero VAD v6.2 from their official places
//! (reusing T3 Code's local GGUF copies if already present), checks every SHA-256 checksum, and warms up the GPU.
//! This is the only time Vrompt uses the internet.
use crate::settings::speech_home;
use crate::speech::{GGUF_SIZE, VAD_SIZE, gguf, vad_gguf};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

type R<T> = Result<T, String>;
const PARAKEET: &str = "https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf";
const PARAKEET_SHA: &str = "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795";
const SILERO_VAD: &str = "https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/a9b2d61c20ae4ddf3644edb34969e8185a485448/silero-vad-v6.2-F32.gguf";
const SILERO_VAD_SHA: &str = "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6";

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

/// Fetches one file into `dir`; anything other than the exact expected SHA-256 is refused.
fn get(dir: &Path, url: &str, want: &str) -> R<PathBuf> {
    let name = url.rsplit('/').next().unwrap_or("file");
    let file = dir.join(name);
    println!("fetching {name}");
    tool(Command::new("curl").args(["-fL", "--retry", "3", "--progress-bar", "-o"]).arg(&file).arg(url))?;
    if sum(&file)? != want {
        return Err(format!("{name} failed checksum verification"));
    }
    Ok(file)
}

/// Extracts every file matching `wanted`, wherever it lies in the archive.
fn unpack(archive: &Path, to: &Path, wanted: impl Fn(&str) -> bool) -> R<()> {
    let out = archive.with_extension("d");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // Windows has its own tar, which knows bz2/gz; Git's tar does not take Windows paths.
    let tar = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe")
    } else {
        "tar".into()
    };
    tool(Command::new(tar).arg("-xf").arg(archive).arg("-C").arg(&out))?;
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut open = vec![out];
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(d).map_err(|e| e.to_string())?.flatten() {
            let (p, n) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if p.is_dir() {
                open.push(p);
            } else if wanted(&n) {
                std::fs::copy(&p, to.join(n)).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

pub fn run() -> R<()> {
    let home = speech_home();
    println!("models and engine: {}", home.display());
    let tmp = home.join("download");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;

    let (name, want) = engine()?;
    if !home.join("engine").join(crate::engine::Engine::library()).exists() {
        let a = get(&tmp, &format!("https://registry.npmjs.org/@transcribe-cpp/{name}/-/{name}-0.6.0.tgz"), want)?;
        unpack(&a, &home.join("engine"), |n| n.ends_with(".dll") || n.ends_with(".dylib"))?;
        unpack(&a, &home.join("engine/licenses"), |n| n.starts_with("LICENSE"))?;
    }

    let vad = vad_gguf(&home);
    if !std::fs::metadata(&vad).is_ok_and(|m| m.len() == VAD_SIZE) {
        let f = get(&tmp, SILERO_VAD, SILERO_VAD_SHA)?;
        std::fs::create_dir_all(vad.parent().unwrap())
            .and_then(|_| std::fs::rename(f, &vad))
            .map_err(|e| e.to_string())?;
    } else {
        println!("using existing Silero VAD: {}", vad.display());
    }

    let good = gguf(&home);
    if !std::fs::metadata(&good).is_ok_and(|m| m.len() == GGUF_SIZE) {
        let f = get(&tmp, PARAKEET, PARAKEET_SHA)?;
        std::fs::create_dir_all(good.parent().unwrap())
            .and_then(|_| std::fs::rename(f, &good))
            .map_err(|e| e.to_string())?;
    } else {
        println!("using existing Parakeet Unified: {}", good.display());
    }

    let _ = std::fs::remove_dir_all(&tmp);
    println!("warming up speech engine (first run on GPU may take up to a minute)...");
    println!("ready: {}", crate::speech::warm_up()?);
    Ok(())
}
