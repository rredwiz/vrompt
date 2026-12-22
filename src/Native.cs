using System.Runtime.InteropServices;

namespace QuickRecord;

static unsafe class Native
{
    public delegate nint WndProc(nint hwnd, uint msg, nint w, nint l);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct WNDCLASSEX { public int cbSize; public uint style; public nint lpfnWndProc; public int a, b; public nint hInstance, hIcon, hCursor, hbr; public string? menu; public string cls; public nint small; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; public int W => R - L; public int H => B - T; }
    [StructLayout(LayoutKind.Sequential)] public struct MSG { public nint hwnd; public uint message; public nint w, l; public uint time; public POINT pt; public uint x; }
    [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO { public int cbSize; public RECT rcMonitor, rcWork; public uint flags; }
    [StructLayout(LayoutKind.Sequential)] public struct CURSORINFO { public int cbSize; public int flags; public nint hCursor; public POINT pt; }
    [StructLayout(LayoutKind.Sequential)] public struct ICONINFO { public int fIcon; public int x, y; public nint mask, color; }
    [StructLayout(LayoutKind.Sequential)] public struct BITMAP { public int type, w, h, stride; public ushort planes, bpp; public nint bits; }
    [StructLayout(LayoutKind.Sequential)] public struct BITMAPINFOHEADER { public int size, w, h; public ushort planes, bpp; public uint comp, img; public int x, y; public uint used, important; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct NOTIFYICONDATA
    {
        public int cbSize; public nint hWnd; public uint uID, uFlags, uCallbackMessage; public nint hIcon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string szTip;
        public uint dwState, dwStateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string szInfo;
        public uint uVersion;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string szInfoTitle;
        public uint dwInfoFlags; public Guid guid; public nint hBalloon;
    }

    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern ushort RegisterClassEx(ref WNDCLASSEX c);
    [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] public static extern nint CreateWindowEx(uint ex, string cls, string name, uint style, int x, int y, int w, int h, nint parent, nint menu, nint inst, nint p);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern nint DefWindowProc(nint h, uint m, nint w, nint l);
    [DllImport("user32")] public static extern bool DestroyWindow(nint h);
    [DllImport("user32")] public static extern bool ShowWindow(nint h, int c);
    [DllImport("user32")] public static extern bool SetWindowPos(nint h, nint after, int x, int y, int w, int hh, uint f);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern int GetMessage(out MSG m, nint h, uint a, uint b);
    [DllImport("user32")] public static extern bool TranslateMessage(ref MSG m);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern nint DispatchMessage(ref MSG m);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern bool PostMessage(nint h, uint m, nint w, nint l);
    [DllImport("user32")] public static extern void PostQuitMessage(int c);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern nint FindWindow(string cls, string? name);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern uint RegisterWindowMessage(string s);
    [DllImport("user32", SetLastError = true)] public static extern bool RegisterHotKey(nint h, int id, uint mod, uint vk);
    [DllImport("user32")] public static extern bool UnregisterHotKey(nint h, int id);
    [DllImport("user32")] public static extern nint SetTimer(nint h, nint id, uint ms, nint f);
    [DllImport("user32")] public static extern bool KillTimer(nint h, nint id);
    [DllImport("user32")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32")] public static extern nint MonitorFromPoint(POINT p, uint f);
    [DllImport("user32")] public static extern bool GetMonitorInfo(nint m, ref MONITORINFO i);
    [DllImport("shcore")] public static extern int GetDpiForMonitor(nint m, int t, out uint x, out uint y);
    [DllImport("user32")] public static extern bool SetWindowDisplayAffinity(nint h, uint a);
    [DllImport("user32")] public static extern bool SetLayeredWindowAttributes(nint h, uint key, byte a, uint f);
    [DllImport("user32")] public static extern bool GetCursorInfo(ref CURSORINFO c);
    [DllImport("user32")] public static extern bool GetIconInfo(nint i, out ICONINFO o);
    [DllImport("user32")] public static extern nint CreateIconIndirect(ref ICONINFO i);
    [DllImport("user32")] public static extern bool DestroyIcon(nint i);
    [DllImport("user32")] public static extern bool DrawIconEx(nint dc, int x, int y, nint icon, int w, int h, uint step, nint br, uint flags);
    [DllImport("user32")] public static extern int GetSystemMetricsForDpi(int i, uint dpi);
    [DllImport("user32")] public static extern uint GetDpiForSystem();
    [DllImport("user32")] public static extern bool SetForegroundWindow(nint h);
    [DllImport("user32")] public static extern nint CreatePopupMenu();
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern bool AppendMenu(nint m, uint f, nint id, string? s);
    [DllImport("user32")] public static extern int TrackPopupMenuEx(nint m, uint f, int x, int y, nint h, nint p);
    [DllImport("user32")] public static extern bool DestroyMenu(nint m);
    [DllImport("user32")] public static extern bool SetMenuDefaultItem(nint m, uint i, uint byPos);
    [DllImport("shell32", CharSet = CharSet.Unicode)] public static extern bool Shell_NotifyIcon(uint msg, ref NOTIFYICONDATA d);
    [DllImport("user32")] public static extern nint GetDC(nint h);
    [DllImport("user32")] public static extern int ReleaseDC(nint h, nint dc);
    [DllImport("gdi32")] public static extern nint CreateCompatibleDC(nint dc);
    [DllImport("gdi32")] public static extern bool DeleteDC(nint dc);
    [DllImport("gdi32")] public static extern nint SelectObject(nint dc, nint o);
    [DllImport("gdi32")] public static extern bool DeleteObject(nint o);
    [DllImport("gdi32")] public static extern int GetObject(nint o, int n, out BITMAP b);
    [DllImport("gdi32")] public static extern nint CreateBitmap(int w, int h, uint planes, uint bpp, nint bits);
    [DllImport("gdi32")] public static extern nint CreateDIBSection(nint dc, ref BITMAPINFOHEADER b, uint use, out nint bits, nint sec, uint off);
    [DllImport("gdi32")] public static extern bool BitBlt(nint d, int x, int y, int w, int h, nint s, int sx, int sy, uint rop);
    [DllImport("gdi32")] public static extern bool GdiFlush();
    [DllImport("dwmapi")] public static extern int DwmSetWindowAttribute(nint h, int a, ref int v, int s);
    [DllImport("kernel32", CharSet = CharSet.Unicode)] public static extern nint GetModuleHandle(string? n);
    [DllImport("kernel32", CharSet = CharSet.Unicode)] public static extern nint CreateWaitableTimerEx(nint a, string? n, uint f, uint acc);
    [DllImport("kernel32")] public static extern bool SetWaitableTimer(nint h, ref long due, int period, nint f, nint a, bool resume);
    [DllImport("kernel32")] public static extern uint WaitForSingleObject(nint h, uint ms);
    [DllImport("kernel32")] public static extern bool CloseHandle(nint h);
    [DllImport("user32", SetLastError = true)] public static extern bool OpenClipboard(nint h);
    [DllImport("user32")] public static extern bool EmptyClipboard();
    [DllImport("user32")] public static extern nint SetClipboardData(uint f, nint m);
    [DllImport("user32")] public static extern bool CloseClipboard();
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern uint RegisterClipboardFormat(string s);
    [DllImport("kernel32")] public static extern nint GlobalAlloc(uint f, nuint n);
    [DllImport("kernel32")] public static extern nint GlobalLock(nint h);
    [DllImport("kernel32")] public static extern bool GlobalUnlock(nint h);
    [DllImport("uxtheme", EntryPoint = "#135")] public static extern int SetPreferredAppMode(int mode);
    [DllImport("uxtheme", EntryPoint = "#136")] public static extern void FlushMenuThemes();
    [DllImport("avrt", CharSet = CharSet.Unicode)] public static extern nint AvSetMmThreadCharacteristics(string s, ref uint i);
    [StructLayout(LayoutKind.Sequential)] public struct DispatcherQueueOptions { public int size, threadType, apartment; }
    [DllImport("coremessaging")] public static extern int CreateDispatcherQueueController(DispatcherQueueOptions o, out nint c);

    static readonly List<WndProc> keep = new();

    public static nint MakeWindow(string cls, WndProc proc, uint ex, uint style, int x, int y, int w, int h, nint parent = 0)
    {
        keep.Add(proc);
        var c = new WNDCLASSEX { cbSize = Marshal.SizeOf<WNDCLASSEX>(), lpfnWndProc = Marshal.GetFunctionPointerForDelegate(proc), hInstance = GetModuleHandle(null), cls = cls };
        RegisterClassEx(ref c);
        nint hwnd = CreateWindowEx(ex, cls, "Quick Record", style, x, y, w, h, parent, 0, c.hInstance, 0);
        if (hwnd == 0) throw new System.ComponentModel.Win32Exception();
        return hwnd;
    }

    public static void Pump()
    {
        while (GetMessage(out var m, 0, 0, 0) > 0) { TranslateMessage(ref m); DispatchMessage(ref m); }
    }

    public static (nint monitor, RECT rect, float scale) MonitorUnderMouse()
    {
        GetCursorPos(out var p);
        nint m = MonitorFromPoint(p, 1);
        var i = new MONITORINFO { cbSize = Marshal.SizeOf<MONITORINFO>() };
        GetMonitorInfo(m, ref i);
        GetDpiForMonitor(m, 0, out uint dx, out _);
        return (m, i.rcMonitor, dx / 96f);
    }

    /// <summary>A 32-bit top-down picture GDI can draw into.</summary>
    public static nint MakeDib(int w, int h, out nint bits)
    {
        var b = new BITMAPINFOHEADER { size = 40, w = w, h = -h, planes = 1, bpp = 32 };
        return CreateDIBSection(0, ref b, 0, out bits, 0, 0);
    }
}
