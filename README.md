<img src="art/vrompt.png" width="96" alt="">

# vrompt

Show it, say it, paste it. Vrompt records your screen and your voice, transcribes what you say locally with the exact same NVIDIA Parakeet Unified EN 0.6B + Silero VAD v6.2 stack T3 Code uses, and puts the video, transcript, and annotated screenshots on your clipboard — ready for one Ctrl+V / Cmd+V into your coding agent.

![The pill while recording, after marking something, paused, and done](art/pill.png)

- **Ctrl+Alt+V** (Mac: **Ctrl+Cmd+V**) starts recording your whole screen; press again to stop and copy everything to your clipboard.
- **Ctrl+Alt+D** (Mac: **Ctrl+Cmd+D**) freezes the screen and opens the **Lightshot-style floating drawing toolbar** (Pen, Line, Arrow, Rectangle, Highlighter, Text, colors, scroll-wheel size, Undo, Clear, Done). Your mouse, live drawing, and voice keep recording into the video while you talk, and the finished annotated screenshot is saved cleanly with full metadata and attached to your paste.
- **Ctrl+Alt+W** (Mac: **Ctrl+Cmd+W**) records only the front window instead of the whole screen.
- **Ctrl+Alt+P** (Mac: **Ctrl+Cmd+P**) pauses and resumes picture and sound.
- **Ctrl+Alt+S** (Mac: **Ctrl+Cmd+S**) drops an instant starred screenshot into the transcript without freezing.

![Drawing on the frozen screen](art/drawing.png)

Clicking the icon in the tray or menu bar starts and stops recording immediately. Right-click opens a minimal menu:
- **Record Screen** / **Record Window**
- **Open Recordings** / **Copy Last Recording**
- **Microphone ›** (pick any microphone or follow your system default)
- **Settings ›** (defaults: **Computer sound** on, **60 fps** on, **Smaller files (HEVC)** on, **Start with Windows / Start at login** on, plus optional **Custom vocabulary…**)

## What you paste

```
Screen recording, 0:25: D:\Recordings\2026-12-29_18-30-00.mp4
Stills folder: D:\Recordings\2026-12-29_18-30-00\
Annotated screenshots (speaker froze the screen and drew on these while talking — inspect these first):
  ★ 0:07–0:15 (frozen 8s, 1920x1080, 1 arrow, 1 box, text: "fix padding") [0-07-drawn.jpg]: D:\Recordings\2026-12-29_18-30-00\0-07-drawn.jpg
0:00 Here's what happens when I open the sidebar. [0-00.jpg]
★ 0:07–0:15 froze screen & drew on [0-07-drawn.jpg] (1 arrow, 1 box, text: "fix padding")
0:08 Right here where I'm pointing, this button overlaps the label. [while over 0-07-drawn.jpg]
0:16 Now when I close it, it snaps back. [0-16.jpg]
```

Every `Ctrl+V` / `Cmd+V` carries both the full structured transcript text and the attached `.mp4`, `.txt`, and annotated `.jpg` screenshots.

## Good to know

- Nothing leaves your computer: no account, no cloud, no telemetry. Only `setup` uses the internet, to fetch `transcribe.cpp` and the models (and automatically reuses T3 Code's copies of Parakeet Unified and Silero VAD if already installed).
- Live captions in the pill and final transcription both use **Parakeet Unified EN 0.6B** on GPU (Metal / Vulkan) with CPU fallback — no silent downgrade to smaller models, and no mid-sentence 14-second chopping.
- An unchanged screen costs almost nothing. Recordings survive crashes or power cuts via fragmented MP4 writing.
- No recording is ever deleted.
- The speech model is English only.

## Build

You need [Rust](https://rustup.rs) and, on Windows, the Visual Studio C++ build tools. One command builds it and sets up the speech engine & models:

```
cargo run --release -- setup
```

After that, start `target/release/vrompt`.

Recordings go to `Recordings` in your Videos folder. `settings.json` is stored in `%LOCALAPPDATA%\vrompt` (or next to the executable if placed there).

### Mac

Requires macOS 14+ on Apple Silicon:

```
cargo run --release -- setup && cargo run --release -- app
```

Move `target/release/Vrompt.app` to Applications and open it. It lives in the menu bar with no Dock icon.

- macOS asks for Microphone and Screen Recording permission on first use.
- Recordings go to `~/Movies/Recordings`; settings and logs live in `~/Library/Application Support/vrompt`.

## Tests

`cargo test` checks the core components. End-to-end headless checks:

```
vrompt try voice-16k-mono.wav 4                       speech recognition end-to-end
vrompt try-picture out.mp4 voice-48k-mono.wav 10      video encoding only
python3 tests/drive.py target/release/vrompt voice-48k-mono.wav out 3:mark 5:draw 6:test-draw 8:draw 12:stop
python3 tests/tray.py target/release/vrompt voice-48k-mono.wav out 20
```

## Licence

Vrompt itself is under the [MIT licence](LICENSE). The models and engine have their own:

| What | Used for | Licence |
|---|---|---|
| [NVIDIA Parakeet Unified EN 0.6B](https://huggingface.co/nvidia/parakeet-unified-en-0.6b) ([GGUF](https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf)) | live captions & final transcription (reuses T3 Code's copy if installed) | [NVIDIA Open Model License](https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/) |
| [Silero VAD v6.2](https://github.com/snakers4/silero-vad) ([GGUF](https://huggingface.co/handy-computer/silero-vad-v6.2-gguf)) | voice activity detection (reuses T3 Code's copy if installed) | MIT |
| [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) 0.6.0 | runs Parakeet & Silero VAD on Metal, Vulkan, or CPU | MIT |
