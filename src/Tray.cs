using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32;

namespace QuickRecord;

/// <summary>What runs all the time: a tray icon and one global key. It starts a Session per recording.</summary>
sealed class Tray
{
    // A tray under test lives next to the real one.
    static readonly string? test = Environment.GetEnvironmentVariable("QR_TEST");
    public static readonly string Class = "QuickRecordTray" + (test != null ? "Test" : "");
    public const uint WM_TOGGLE = 0x8010, WM_QUIT_APP = 0x8011;
    const uint WM_ICON = 0x8012, WM_SESSION = 0x8013;

    readonly nint hwnd;
    readonly uint taskbarCreated = Native.RegisterWindowMessage("TaskbarCreated");
    readonly Settings set = Settings.Load();
    string key = "";
    Process? session;
    string phase = "";   // "", starting, recording, saving, done
    bool quitting;
    nint icon;

    Tray()
    {
        try { Native.SetPreferredAppMode(1); Native.FlushMenuThemes(); } catch { } // dark menu in dark mode
        hwnd = Native.MakeWindow(Class, Proc, 0x80, 0x80000000, 0, 0, 0, 0);
        TakeKey();
        ShowIcon(0);
        Log.Write($"tray started, key: {(key == "" ? "none free" : key)}");
    }

    public static int Run(bool recordNow)
    {
        using var one = new Mutex(true, Class, out bool first);
        if (!first)
        {
            // Already running: the shortcut is just another way to press the key.
            if (recordNow) { nint h = Native.FindWindow(Class, null); if (h != 0) Native.PostMessage(h, WM_TOGGLE, 0, 0); }
            return 0;
        }
        var t = new Tray();
        if (recordNow) t.Toggle(); else t.Prepare();
        Native.Pump();
        return 0;
    }

    void TakeKey()
    {
        foreach (var k in new[] { set.Key, "Ctrl+Alt+V", "Ctrl+Alt+Shift+R", "Pause" })
        {
            var (mod, vk) = new Settings { Key = k }.ParseKey();
            if (vk != 0 && Native.RegisterHotKey(hwnd, 1, mod, vk)) { key = k; return; }
            Log.Write($"key {k} is taken");
        }
    }


    nint Proc(nint h, uint msg, nint w, nint l)
    {
        if (msg == taskbarCreated) { ShowIcon(0); return 0; }
        switch (msg)
        {
            case 0x312: Toggle(); return 0;                       // the key
            case WM_TOGGLE: Toggle(); return 0;
            case WM_QUIT_APP: Quit(); return 0;
            case WM_SESSION: Phase((int)w, l); return 0;
            case WM_ICON:
                int ev = (int)l & 0xFFFF;
                if (ev is 0x400 or 0x401) Toggle();               // click, or Enter on the icon
                else if (ev == 0x7B) Menu((short)((int)w & 0xFFFF), (short)(((int)w >> 16) & 0xFFFF));
                return 0;
            case 0x1A: if (l != 0 && Marshal.PtrToStringUni(l) == "ImmersiveColorSet") ShowIcon(1); return 0; // light or dark changed
            case 0x11: return 1;
            case 0x16: if (w != 0) Quit(); return 0;              // Windows is shutting down
        }
        return Native.DefWindowProc(h, msg, w, l);
    }

    void Toggle()
    {
        if (quitting) return;
        if (session != null && phase is "starting" or "recording") { Send("stop"); phase = "saving"; ShowIcon(1); return; }
        // Pressed again while the last one is still saving or saying "Copied": that one finishes by itself.
        if (session != null) Send("hide");
        Start("session");
    }

    int number;
    void Start(string mode)
    {
        int me = ++number;
        var p = mode == "session" ? Take() : Launch(mode);
        if (mode == "session") { session = p; phase = "starting"; ShowIcon(1); }
        new Thread(() =>
        {
            string? s;
            while ((s = p.StandardOutput.ReadLine()) != null)
            {
                int what = s.StartsWith("recording") ? 1 : s.StartsWith("saving") ? 2 : 3;
                Native.PostMessage(hwnd, WM_SESSION, me, what);
            }
            p.WaitForExit();
            Native.PostMessage(hwnd, WM_SESSION, me, 4);
        }) { IsBackground = true }.Start();
    }

    // One session waits ready, so that a recording starts at once instead of after loading .NET.
    Process? ready;
    Process Take()
    {
        var p = ready is { HasExited: false } ? ready : Launch("session", "--standby");
        ready = null;
        p.StandardInput.WriteLine("go"); p.StandardInput.Flush();
        return p;
    }

    void Prepare() { if (!quitting && ready is not { HasExited: false }) ready = Launch("session", "--standby"); }

    static Process Launch(params string[] how)
    {
        var i = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, RedirectStandardInput = true, RedirectStandardOutput = true };
        foreach (var x in how) i.ArgumentList.Add(x);
        // Tests only: a pretend microphone and a small region instead of the real thing.
        foreach (var x in (test ?? "").Split('|', StringSplitOptions.RemoveEmptyEntries)) i.ArgumentList.Add(x);
        return Process.Start(i)!;
    }

    void Phase(int who, nint what)
    {
        if (who != number) return;
        phase = what switch { 1 when phase == "starting" => "recording", 2 => "saving", 3 => "done", 4 => "", _ => phase };
        if (what == 4) { session?.Dispose(); session = null; if (quitting) Leave(); else Prepare(); }
        ShowIcon(1);
    }

    void Send(string s) { try { session!.StandardInput.WriteLine(s); session.StandardInput.Flush(); } catch { } }

    void Quit()
    {
        if (quitting) return;
        quitting = true;
        Native.UnregisterHotKey(hwnd, 1);
        if (session == null) { Leave(); return; }
        // A running recording is saved first, never thrown away.
        if (phase is "starting" or "recording") Send("stop");
    }

    void Leave()
    {
        var d = Data(); Native.Shell_NotifyIcon(2, ref d);
        try { ready?.StandardInput.Close(); } catch { }
        Log.Write("tray ended");
        Native.PostQuitMessage(0);
    }

    // ---------------------------------------------------------------- icon and menu

    Native.NOTIFYICONDATA Data() => new() { cbSize = Marshal.SizeOf<Native.NOTIFYICONDATA>(), hWnd = hwnd, uID = 1, szTip = "", szInfo = "", szInfoTitle = "" };

    bool Recording => phase is "starting" or "recording";

    void ShowIcon(uint how)
    {
        bool light = (Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme", 0) as int?) == 1;
        nint fresh = Icon(Native.GetSystemMetricsForDpi(49, Native.GetDpiForSystem()), light, Recording);
        var d = Data();
        d.uFlags = 1 | 2 | 4 | 0x80; d.uCallbackMessage = WM_ICON; d.hIcon = fresh;
        d.szTip = Recording ? $"Recording, {key} stops" : key == "" ? "Quick Record" : $"Quick Record, {key}";
        Native.Shell_NotifyIcon(how, ref d);
        if (how == 0) { d.uVersion = 4; Native.Shell_NotifyIcon(4, ref d); }
        if (icon != 0) Native.DestroyIcon(icon);
        icon = fresh;
    }

    /// <summary>A ring with a dot in the taskbar's own ink; red and filled while recording.</summary>
    static nint Icon(int size, bool light, bool recording)
    {
        nint dib = Native.MakeDib(size, size, out nint bits);
        double c = size / 2.0, outer = size * 0.44, wide = Math.Max(1.2, size * 0.075), dot = size * 0.22;
        unsafe
        {
            var p = (uint*)bits;
            for (int y = 0; y < size; y++)
                for (int x = 0; x < size; x++)
                {
                    double r = Math.Sqrt((x + .5 - c) * (x + .5 - c) + (y + .5 - c) * (y + .5 - c));
                    double ring = Math.Clamp(outer - r + .5, 0, 1) * Math.Clamp(r - (outer - wide) + .5, 0, 1);
                    double mid = Math.Clamp((recording ? outer * 0.66 : dot) - r + .5, 0, 1);
                    double a = Math.Max(ring, mid);
                    uint ink = recording ? 0xFF5F57u : light ? 0x1A1A1Au : 0xFFFFFFu;
                    uint A = (uint)(a * 255);
                    p[y * size + x] = A << 24 | (((ink >> 16) & 255) * A / 255) << 16 | (((ink >> 8) & 255) * A / 255) << 8 | (ink & 255) * A / 255;
                }
        }
        nint mask = Native.CreateBitmap(size, size, 1, 1, 0);
        var ii = new Native.ICONINFO { fIcon = 1, mask = mask, color = dib };
        nint i = Native.CreateIconIndirect(ref ii);
        Native.DeleteObject(dib); Native.DeleteObject(mask);
        return i;
    }

    void Menu(int x, int y)
    {
        nint m = Native.CreatePopupMenu();
        Native.AppendMenu(m, 0, 1, (Recording ? "Stop recording" : "Record") + (key == "" ? "" : "\t" + key));
        Native.AppendMenu(m, 0x800, 0, null);
        Native.AppendMenu(m, 0, 2, "Open the recordings folder");
        Native.AppendMenu(m, 0, 3, "Copy the last one again");
        Native.AppendMenu(m, 0x800, 0, null);
        Native.AppendMenu(m, set.ComputerSound ? 8u : 0, 4, "Computer sound");
        Native.AppendMenu(m, Settings.StartsWithWindows ? 8u : 0, 5, "Start with Windows");
        Native.AppendMenu(m, 0x800, 0, null);
        Native.AppendMenu(m, 0, 6, "Quit");
        Native.SetForegroundWindow(hwnd);
        int c = Native.TrackPopupMenuEx(m, 0x100 | 0x80 | 2, x, y, hwnd, 0);
        Native.DestroyMenu(m);
        Native.PostMessage(hwnd, 0, 0, 0);
        switch (c)
        {
            case 1: Toggle(); break;
            case 2: Directory.CreateDirectory(set.Folder); Process.Start(new ProcessStartInfo("explorer.exe") { ArgumentList = { set.Folder } })?.Dispose(); break;
            case 3: Start("copylast"); break;
            case 4: set.ComputerSound = !set.ComputerSound; set.Save(); break;
            case 5: Settings.StartsWithWindows = !Settings.StartsWithWindows; break;
            case 6: Quit(); break;
        }
    }
}
