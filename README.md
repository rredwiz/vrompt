# quick record

Records the screen and your voice, then puts both on the clipboard.

- **Ctrl+Alt+V** starts, the same again stops. Clicking the tray icon or the Start menu entry does the same.
- Recordings land in `D:\Recordings`, an mp4 and a txt (what was said, with times) each. Nothing is ever deleted.
- What you say becomes text on this computer only.
- `app\settings.json` (made by the tray menu) holds the key and the folder.

Build: `build.ps1`. Models: `models.ps1` fetches them again, pinned by checksum.
