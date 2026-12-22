# quick record

Records the screen and your voice, then puts both on the clipboard.

- **Ctrl+Alt+V** starts, the same again stops. Clicking the tray icon or the Start menu entry does the same.
- Recordings land in `D:\Recordings`, an mp4 and a txt (what was said, with times) each. Nothing is ever deleted.
- The video shows its running time in the bottom left corner, the same clock as in the txt.
- What you say becomes text on this computer only. The final text comes from Parakeet Unified, the model T3 Code dictates with, on the graphics card after the stop; the words in the pill come from a small one on the processor.
- `app\settings.json` (made by the tray menu) holds the key, the folder and `Words`: names and jargon the recogniser should know.

Build: `build.ps1`. Models: `models.ps1` fetches them and the engine again, pinned by checksum; the licences are named there.

Test the text without recording: `app\QuickRecord.exe try voice-16k-mono.wav 4` (4 times real time). Test the video with a made-up picture: `app\QuickRecord.exe try-picture out.mp4 voice-48k.wav 10`.
