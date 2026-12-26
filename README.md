<img src="art/vrompt.png" width="96" alt="">

# vrompt

Show it, say it, paste it. Vrompt records your screen and your voice, turns what you say into text on your own computer, and puts both on the clipboard, ready for a coding agent.

![The pill while recording, after marking something, paused, and done](art/pill.png)

- **Ctrl+Alt+V** starts, the same again stops. Then paste: you get the video, the text with times, and the pictures you marked.
- **Ctrl+Alt+W** records only the window in front. Switch to a private chat and it stays out of the video.
- **Ctrl+Alt+P** pauses picture and sound, and goes on.
- **Ctrl+Alt+S** puts a star and a picture of that moment in the text.
- **Ctrl+Alt+D** freezes the screen so you can draw on it. Drag to draw, Shift for an arrow, Ctrl for a box, right click to undo, Esc to go on. You keep talking meanwhile, and the drawing is in the video and in the text.

![Drawing on the frozen screen](art/drawing.png)

On a Mac the keys are **Ctrl+Cmd** with the same letters.

Clicking the icon in the tray or menu bar starts and stops as well. The rest is in its menu (right click): names and jargon it should know, 60 pictures a second, smaller files, computer sound, start at login.

## What you paste

```
Screen recording, 0:19: D:\Recordings\2026-12-25_20-24-17.mp4
Stills, named by their time: D:\Recordings\2026-12-25_20-24-17\
Look at the stars first: the speaker drew on those pictures.
0:00 So the first thing I want to show you is the menu. [0-00.jpg]
0:05 When I open it, the button on the left, it moves a little bit. [0-06.jpg]
★ 0:07 drawn on [0-07-drawn.jpg]
```

Every line has a sharp still in the folder next to the video. A line without one looks like the line before.

## Good to know

- Nothing leaves your computer: no account, no cloud, no telemetry. Only `setup` uses the internet, to fetch the models.
- Text is written while you talk, so it is there about as soon as you stop. While a game or film fills the screen, that work waits until the stop.
- An unchanged screen costs almost nothing. A page of code that scrolls half the time takes about 3 MB a minute at 1080p; games take more.
- If the program or the computer dies, the video plays up to the last second or so, and the stills up to then are there. The text can be up to about half a minute behind.
- No recording is ever deleted.
- "Only the window in front" is about the picture on Windows: computer sound still records everything you hear. On a Mac you get only the sound of that program. The menu turns computer sound off.
- The speech models know English only.

## Build

You need [Rust](https://rustup.rs) and, on Windows, the Visual Studio C++ build tools. Then one command builds it and fetches the models (about 1 GB):

```
cargo run --release -- setup
```

After that, start `target/release/vrompt`. It needs the `.dll` files next to it, so move the folder as a whole.

Recordings go to `Recordings` in your videos folder. `Folder` in `settings.json` changes that, and the keys; the file is in `%LOCALAPPDATA%\vrompt`, or next to the program if you put it there.

### Mac

You need macOS 14 or newer and an Apple Silicon Mac. This builds it, fetches the models and makes the app:

```
cargo run --release -- setup && cargo run --release -- app
```

Move `target/release/Vrompt.app` to your Applications folder and open it. It has no Dock icon, only the one in the menu bar.

- macOS asks for the microphone and for screen recording the first time. If one is missing, the pill says so, and the menu has an entry that takes you to the right page of System Settings.
- The app is signed only on your own computer, so macOS sees every new build as another app and you have to allow both again.
- Recordings go to `~/Movies/Recordings`. `settings.json` is in `~/Library/Application Support/vrompt`.
- The pill is not in the video. While you draw, the mouse pointer stays in the frozen picture where it was.

## Tests

`cargo test` checks the parts. These run the whole program out of sight, with a made-up picture and a wav file, never your screen or microphone:

```
vrompt try voice-16k-mono.wav 4                       the text only, 4 times as fast
vrompt try-picture out.mp4 voice-48k-mono.wav 10      the video only
python tests/drive.py vrompt.exe voice-48k-mono.wav out 3:mark 5:draw 6:test-draw 8:draw 12:stop
python tests/tray.py vrompt.exe voice-48k-mono.wav out 20
```

On a Mac, use `python3` and `target/release/vrompt`. `say -o voice-48k-mono.wav --data-format=LEI16@48000 "The button is too low."` makes a voice without playing it.

## Licence

Vrompt itself is under the [MIT licence](LICENSE). The models and engines have their own:

### Models, engine and their licences

`setup` fetches these from their official places and checks each by its checksum. None of them is in this repository.

| What | Used for | Licence |
|---|---|---|
| [NVIDIA Parakeet Unified EN 0.6B](https://huggingface.co/nvidia/parakeet-unified-en-0.6b) ([GGUF](https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf)) | the text you get; T3 Code's copy is used if you have it | [NVIDIA Open Model License](https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/) |
| NVIDIA streaming FastConformer, 480 ms | the words in the pill | CC-BY-4.0 |
| NVIDIA Parakeet TDT 110M | stands in if the first one fails | CC-BY-4.0 |
| [Silero VAD](https://github.com/snakers4/silero-vad) | hears when somebody speaks | MIT |
| [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) 0.6.0 | runs Parakeet on the graphics card | MIT |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) 2.0.4, with [ONNX Runtime](https://github.com/microsoft/onnxruntime) | runs the small models | Apache-2.0, MIT |
