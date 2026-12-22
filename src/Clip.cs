using System.Runtime.InteropServices;
using System.Text;

namespace QuickRecord;

/// <summary>What one Ctrl+V gives. Browsers and Electron programs (T3 Code, Discord) only see the files when there are any, so
/// the text goes along twice: as the .txt next to the mp4, and as plain text for everything that pastes text.</summary>
static class Clip
{
    public static string TextFor(string mp4, double seconds, IReadOnlyList<(double at, string text)> lines)
    {
        var sb = new StringBuilder($"Screen recording, {Pill.Clock(seconds)}: {mp4}");
        if (lines.Count == 0) sb.Append("\n(nothing was said)");
        foreach (var (at, text) in lines) sb.Append($"\n{Pill.Clock(at)} {text}");
        return sb.ToString();
    }

    public static string TextFileOf(string mp4) => Path.ChangeExtension(mp4, ".txt");

    public static bool Copy(nint owner, string mp4, string text)
    {
        // Another program may hold the clipboard for a moment.
        bool open = false;
        for (int i = 0; i < 60 && !(open = Native.OpenClipboard(owner)); i++) Thread.Sleep(25);
        if (!open) return false;
        try
        {
            Native.EmptyClipboard();
            Put(13, Encoding.Unicode.GetBytes(text.Replace("\n", "\r\n") + "\0"));
            string txt = TextFileOf(mp4);
            Put(15, File.Exists(txt) ? Drop(mp4, txt) : Drop(mp4));
            Put(Native.RegisterClipboardFormat("Preferred DropEffect"), BitConverter.GetBytes(1)); // copy, never move
            // What was said stays on this computer, also when Windows syncs its clipboard.
            Put(Native.RegisterClipboardFormat("CanUploadToCloudClipboard"), BitConverter.GetBytes(0));
            return true;
        }
        finally { Native.CloseClipboard(); }
    }

    static byte[] Drop(params string[] files)
    {
        var names = Encoding.Unicode.GetBytes(string.Join('\0', files) + "\0\0");
        var b = new byte[20 + names.Length];
        b[0] = 20;   // where the names begin
        b[16] = 1;   // unicode
        names.CopyTo(b, 20);
        return b;
    }

    static void Put(uint format, byte[] data)
    {
        nint h = Native.GlobalAlloc(2, (nuint)data.Length);
        Marshal.Copy(data, 0, Native.GlobalLock(h), data.Length);
        Native.GlobalUnlock(h);
        Native.SetClipboardData(format, h);
    }
}
