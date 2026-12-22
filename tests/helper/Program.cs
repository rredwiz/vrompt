// Test helper. window X Y W H SECONDS: a window that never takes the focus, shows a picture and turns white for 100 ms on every whole second.
// grab X Y W H out.bmp: a piece of the screen, for looking at the pill over that window. hit X Y: which window a click there would reach.
using System.Diagnostics;
using System.Runtime.InteropServices;
using QuickRecord;

static unsafe class P
{
    [DllImport("user32")] static extern nint WindowFromPoint(Native.POINT p);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(nint h, char[] s, int n);
    [DllImport("user32")] static extern nint GetForegroundWindow();
    [DllImport("user32")] static extern bool PeekMessage(out Native.MSG m, nint h, uint a, uint b, uint r);
    static void Main(string[] a)
    {
        int N(int i) => int.Parse(a[i]);
        if (a[0] == "beep") { Beep.Run(double.Parse(a[1]), a[2]); return; }
        if (a[0] == "hit")
        {
            var c = new char[200]; int n = GetClassName(WindowFromPoint(new() { X = N(1), Y = N(2) }), c, 200);
            var d = new char[200]; int k = GetClassName(GetForegroundWindow(), d, 200);
            File.WriteAllText(a[3], $"under: {new string(c, 0, n)}  focus: {new string(d, 0, k)}"); return;
        }
        if (a[0] == "grab")
        {
            int w = N(3), h = N(4);
            nint s = Native.GetDC(0), dc = Native.CreateCompatibleDC(s), b = Native.MakeDib(w, h, out nint bits);
            Native.SelectObject(dc, b); Native.BitBlt(dc, 0, 0, w, h, s, N(1), N(2), 0x00CC0020 | 0x40000000); Native.GdiFlush();
            using var f = File.Create(a[5]);
            var head = new byte[54]; head[0] = (byte)'B'; head[1] = (byte)'M';
            BitConverter.GetBytes(54 + w * h * 4).CopyTo(head, 2); head[10] = 54; head[14] = 40;
            BitConverter.GetBytes(w).CopyTo(head, 18); BitConverter.GetBytes(-h).CopyTo(head, 22); head[26] = 1; head[28] = 32;
            f.Write(head); f.Write(new ReadOnlySpan<byte>((void*)bits, w * h * 4));
            return;
        }
        if (a[0] == "window")
        {
            int x = N(1), y = N(2), w = N(3), h = N(4); double secs = double.Parse(a[5]);
            bool light = a.Contains("light"), ends = a.Contains("ends"), flash = a.Contains("flash") || ends, busy = a.Contains("busy");
            nint hw = Native.MakeWindow("QuickRecordTestWindow", (q, m, wp, lp) => m == 0x21 ? 3 : Native.DefWindowProc(q, m, wp, lp), 0x8 | 0x80 | 0x08000000, 0x80000000, x, y, w, h);
            Native.ShowWindow(hw, 4);
            Native.SetWindowPos(hw, -1, 0, 0, 0, 0, 0x13);
            nint dc = Native.GetDC(hw), mem = Native.CreateCompatibleDC(dc), pic = Native.MakeDib(w, h, out nint bits);
            Native.SelectObject(mem, pic);
            var p = (uint*)bits; var all = Stopwatch.StartNew();
            while (all.Elapsed.TotalSeconds < secs)
            {
                while (PeekMessage(out var m, 0, 0, 0, 1)) Native.DispatchMessage(ref m);
                double t = Stopwatch.GetTimestamp() / (double)Stopwatch.Frequency;
                double k = all.Elapsed.TotalSeconds;
                bool on = flash && t % 1 < 0.1 && (!ends || k < 12 || k > secs - 14);
                for (int j = 0; j < h; j++) for (int i = 0; i < w; i++)
                {
                    uint c;
                    if (on) c = 0xFFFFFFFF;
                    else if (busy) { int q = i + (int)(k * 90), z = j + (int)(k * 40); uint u = (uint)(q * 374761393 + z * 668265263); u = (u ^ (u >> 13)) * 1274126177; int g = (int)((u >> 24) & 63) + 90 + (int)(50 * Math.Sin(q * 0.05) * Math.Cos(z * 0.07)); c = 0xFF000000 | (uint)g << 16 | (uint)(g * 3 / 4) << 8 | (uint)(g / 2); }
                    else if (flash) { int bar = (int)(k * 120) % w; c = Math.Abs(i - bar) < 6 ? 0xFF3070C0u : ((i / 16 + j / 16) & 1) == 0 ? 0xFF101418u : 0xFF20262Cu; }
                    else
                    {
                        // canyon-like bands, so blur and tint can be judged
                        double v = Math.Sin(i * 0.013 + Math.Sin(j * 0.05) * 2) + Math.Sin(j * 0.09 + i * 0.004);
                        int r = (int)(150 + 60 * v), g = (int)(95 + 45 * v), bl = (int)(70 + 40 * Math.Sin(i * 0.02));
                        if (light) { r = 200 + r / 5; g = 205 + g / 5; bl = 210 + bl / 6; }
                        if (((i + j) / 22) % 5 == 0) { r = r * 2 / 3; g = g * 2 / 3; }
                        c = 0xFF000000 | (uint)Math.Clamp(r, 0, 255) << 16 | (uint)Math.Clamp(g, 0, 255) << 8 | (uint)Math.Clamp(bl, 0, 255);
                    }
                    p[j * w + i] = c;
                }
                Native.BitBlt(dc, 0, 0, w, h, mem, 0, 0, 0x00CC0020);
                Thread.Sleep(flash ? 4 : 200);
            }
        }
    }
}
