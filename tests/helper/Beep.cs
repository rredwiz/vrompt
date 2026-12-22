// beep SECONDS out.txt: plays a short tone into the silent virtual cable on every whole second (when the window flashes),
// listens to the cable's other end, and writes how late the tone arrives there. That is the cable's own delay.
using System.Diagnostics;
using System.Runtime.InteropServices;
namespace QuickRecord;

[ComImport, Guid("F294ACFC-3146-4483-A7BF-ADDCA7C260E2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioRenderClient { [PreserveSig] int GetBuffer(uint n, out nint p); [PreserveSig] int ReleaseBuffer(uint n, uint flags); }

static unsafe class Beep
{
    public static void Run(double seconds, string file)
    {
        var all = (IMMDeviceEnumerator)new MMDeviceEnumerator();
        all.EnumAudioEndpoints(0, 1, out var list); list.GetCount(out uint count);
        IMMDevice? dev = null;
        for (uint i = 0; i < count; i++)
        {
            list.Item(i, out var d); d.OpenPropertyStore(0, out var st);
            var k = new PROPERTYKEY { fmt = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"), pid = 14 }; st.GetValue(ref k, out var v);
            if (Marshal.PtrToStringUni(v.p)!.StartsWith("CABLE Input")) dev = d;
        }
        if (dev == null) throw new Exception("no virtual cable"); // never fall back to real speakers
        var iid = typeof(IAudioClient).GUID; dev.Activate(ref iid, 23, 0, out object o); var c = (IAudioClient)o;
        var f = new WAVEFORMATEX { tag = 3, ch = 2, rate = 48000, bytes = 384000, align = 8, bits = 32 };
        Marshal.ThrowExceptionForHR(c.Initialize(0, 0x88000000, 400_000, 0, ref f, 0));
        c.GetBufferSize(out uint size); iid = typeof(IAudioRenderClient).GUID; c.GetService(ref iid, out o); var r = (IAudioRenderClient)o;
        long born = Stopwatch.GetTimestamp(); double fr = Stopwatch.Frequency;
        var track = new Track(); using var listen = new WasapiSource(track, born, false, "CABLE Output");
        c.Start();
        var delays = new List<double>(); long at = 48000; var buf = new float[960]; bool loud = false; double phase = 0; long quiet = 0;
        while ((Stopwatch.GetTimestamp() - born) / fr < seconds)
        {
            c.GetCurrentPadding(out uint pad); uint n = size - pad;
            if (n > 0)
            {
                double t = Stopwatch.GetTimestamp() / fr + pad / 48000.0;
                r.GetBuffer(n, out nint p); var s = (float*)p;
                for (uint i = 0; i < n; i++) { double q = (t + i / 48000.0) % 1; phase += 2 * Math.PI * 1000 / 48000; s[i * 2] = s[i * 2 + 1] = q < 0.1 ? 0.5f * (float)Math.Sin(phase) : 0; }
                r.ReleaseBuffer(n, 0);
            }
            while (track.Written > at + 480)
            {
                Array.Clear(buf); track.Add(at, buf);
                for (int i = 0; i < 480; i++) { if (Math.Abs(buf[i * 2]) > 0.1) { if (!loud && quiet > 9600) { double q = (born / fr + (at + i) / 48000.0) % 1; delays.Add((q > 0.5 ? q - 1 : q) * 1000); } loud = true; quiet = 0; } else if (++quiet > 480) loud = false; }
                at += 480;
            }
            Thread.Sleep(3);
        }
        c.Stop();
        File.WriteAllText(file, $"{delays.Skip(1).DefaultIfEmpty(double.NaN).Average():0.0} ms cable delay from {delays.Count} tones ({string.Join(" ", delays.Select(x => x.ToString("0")))})");
    }
}
