using System.Diagnostics;
using System.Runtime.InteropServices;

namespace QuickRecord;

/// <summary>Sound at 48 kHz on the recording's own clock: sample 0 is the first picture.</summary>
class Track
{
    readonly float[] ring = new float[48000 * 20 * 2]; // 20 s, stereo
    readonly object gate = new();
    long end;         // first sample nobody wrote yet
    public long Written { get { lock (gate) return end; } }
    int Len => ring.Length / 2;

    /// <summary>Puts a packet where its time stamp says. Up to 20 ms of difference is only jitter and is joined seamlessly.</summary>
    public void Put(long at, ReadOnlySpan<float> stereo)
    {
        lock (gate)
        {
            long pos = Math.Abs(at - end) <= 960 ? end : at;
            int n = stereo.Length / 2, skip = 0;
            if (pos < end) { skip = (int)Math.Min(n, end - pos); pos = end; }
            if (n - skip <= 0) return;
            for (long p = Math.Max(end, pos - Len); p < pos; p++) { int i = (int)(p % Len) * 2; ring[i] = ring[i + 1] = 0; }
            for (int k = skip; k < n; k++, pos++) { int i = (int)(pos % Len) * 2; ring[i] = stereo[k * 2]; ring[i + 1] = stereo[k * 2 + 1]; }
            end = pos;
        }
    }

    public void Add(long from, Span<float> mix)
    {
        lock (gate)
            for (int k = 0; k < mix.Length / 2; k++)
            {
                long p = from + k;
                if (p < 0 || p >= end || p < end - Len) continue;
                int i = (int)(p % Len) * 2;
                mix[k * 2] += ring[i]; mix[k * 2 + 1] += ring[i + 1];
            }
    }
}

interface ISoundSource : IDisposable { bool Alive { get; } }

/// <summary>One WASAPI device in shared mode: the default microphone, or what the computer plays (loopback).</summary>
class WasapiSource : ISoundSource
{
    readonly Thread thread;
    volatile bool stop;
    public bool Alive { get; private set; }
    public string Error { get; private set; } = "";
    readonly ManualResetEventSlim started = new();

    public WasapiSource(Track track, long t0, bool loopback, string? nameForTests = null)
    {
        thread = new Thread(() => Run(track, t0, loopback, nameForTests)) { IsBackground = true, Name = loopback ? "computer sound" : "microphone" };
        thread.SetApartmentState(ApartmentState.MTA);
        thread.Start();
    }

    void Run(Track track, long t0, bool loopback, string? name)
    {
        uint task = 0;
        Native.AvSetMmThreadCharacteristics("Audio", ref task);
        while (!stop)
        {
            try { Capture(track, t0, loopback, name); }
            catch (Exception e) { Error = e.Message; }
            Alive = false;
            // The device went away or changed: look again now and then.
            for (int i = 0; i < 10 && !stop; i++) Thread.Sleep(50);
        }
    }

    unsafe void Capture(Track track, long t0, bool loopback, string? name)
    {
        var all = (IMMDeviceEnumerator)new MMDeviceEnumerator();
        IMMDevice device;
        if (name != null) device = ByName(all, name) ?? throw new Exception("no such device");
        else Marshal.ThrowExceptionForHR(all.GetDefaultAudioEndpoint(loopback ? 0 : 1, 0, out device));
        device.GetId(out string id);
        var iid = typeof(IAudioClient).GUID;
        Marshal.ThrowExceptionForHR(device.Activate(ref iid, 23, 0, out object o));
        var client = (IAudioClient)o;
        var f = new WAVEFORMATEX { tag = 3, ch = 2, rate = 48000, bytes = 48000 * 8, align = 8, bits = 32 };
        // Windows itself turns whatever the device has into 48 kHz stereo.
        uint flags = 0x80000000 | 0x08000000 | (loopback ? 0x00020000u : 0);
        Marshal.ThrowExceptionForHR(client.Initialize(0, flags, 2_000_000, 0, ref f, 0));
        iid = typeof(IAudioCaptureClient).GUID;
        Marshal.ThrowExceptionForHR(client.GetService(ref iid, out o));
        var cap = (IAudioCaptureClient)o;
        Marshal.ThrowExceptionForHR(client.Start());
        Alive = true;
        var check = Stopwatch.StartNew();
        try
        {
            while (!stop)
            {
                Thread.Sleep(10);
                while (true)
                {
                    Marshal.ThrowExceptionForHR(cap.GetNextPacketSize(out uint n));
                    if (n == 0) break;
                    int hr = cap.GetBuffer(out nint data, out n, out uint fl, out _, out ulong qpc);
                    Marshal.ThrowExceptionForHR(hr);
                    if (n == 0) break;
                    // qpc is in 100 ns; t0 in Stopwatch ticks, which are the same clock.
                    long t100 = (long)(t0 * (10_000_000.0 / Stopwatch.Frequency));
                    long at = (fl & 4) != 0 ? track.Written : ((long)qpc - t100) * 48000 / 10_000_000;
                    if ((fl & 2) != 0) track.Put(at, new float[n * 2]);
                    else track.Put(at, new ReadOnlySpan<float>((void*)data, (int)n * 2));
                    cap.ReleaseBuffer(n);
                }
                if (name == null && check.ElapsedMilliseconds > 1500)
                {
                    check.Restart();
                    if (all.GetDefaultAudioEndpoint(loopback ? 0 : 1, 0, out var d2) == 0) { d2.GetId(out string id2); if (id2 != id) return; }
                }
            }
        }
        finally { client.Stop(); Marshal.ReleaseComObject(cap); Marshal.ReleaseComObject(client); }
    }

    static IMMDevice? ByName(IMMDeviceEnumerator all, string name)
    {
        all.EnumAudioEndpoints(1, 1, out var list);
        list.GetCount(out uint n);
        for (uint i = 0; i < n; i++)
        {
            list.Item(i, out var d);
            d.OpenPropertyStore(0, out var store);
            var key = new PROPERTYKEY { fmt = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"), pid = 14 };
            store.GetValue(ref key, out var v);
            if ((Marshal.PtrToStringUni(v.p) ?? "").Contains(name, StringComparison.OrdinalIgnoreCase)) return d;
        }
        return null;
    }

    public void Dispose() { stop = true; thread.Join(1500); }
}

/// <summary>For tests: a wav file (48 kHz, 16 bit, mono) played in real time as if it were the microphone.</summary>
class WavSource : ISoundSource
{
    readonly Thread thread;
    volatile bool stop;
    public bool Alive => true;
    public WavSource(Track track, long t0, string file)
    {
        var b = File.ReadAllBytes(file);
        int o = 12;
        while (System.Text.Encoding.ASCII.GetString(b, o, 4) != "data") o += 8 + BitConverter.ToInt32(b, o + 4);
        o += 8;
        thread = new Thread(() =>
        {
            long at = 0;
            var chunk = new float[960];
            while (!stop)
            {
                long now = (Stopwatch.GetTimestamp() - t0) * 48000 / Stopwatch.Frequency;
                while (at + 480 <= now)
                {
                    for (int i = 0; i < 480; i++)
                    {
                        long k = o + (at + i) * 2;
                        chunk[i * 2] = chunk[i * 2 + 1] = k + 1 < b.Length ? BitConverter.ToInt16(b, (int)k) / 32768f : 0.0005f * ((i & 1) * 2 - 1);
                    }
                    track.Put(at, chunk);
                    at += 480;
                }
                Thread.Sleep(5);
            }
        }) { IsBackground = true };
        thread.Start();
    }
    public void Dispose() { stop = true; thread.Join(500); }
}

[StructLayout(LayoutKind.Sequential, Pack = 1)] struct WAVEFORMATEX { public ushort tag, ch; public uint rate, bytes; public ushort align, bits, cb; }
[StructLayout(LayoutKind.Sequential)] struct PROPERTYKEY { public Guid fmt; public int pid; }
[StructLayout(LayoutKind.Sequential)] struct PROPVARIANT { public ushort vt, a, b, c; public nint p, q; }
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumerator { }
[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator { [PreserveSig] int EnumAudioEndpoints(int flow, int mask, out IMMDeviceCollection c); [PreserveSig] int GetDefaultAudioEndpoint(int flow, int role, out IMMDevice d); }
[ComImport, Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceCollection { [PreserveSig] int GetCount(out uint n); [PreserveSig] int Item(uint i, out IMMDevice d); }
[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice
{
    [PreserveSig] int Activate(ref Guid iid, int ctx, nint p, [MarshalAs(UnmanagedType.IUnknown)] out object o);
    [PreserveSig] int OpenPropertyStore(int access, out IPropertyStore s);
    [PreserveSig] int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
}
[ComImport, Guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IPropertyStore { [PreserveSig] int GetCount(out int n); [PreserveSig] int GetAt(int i, out PROPERTYKEY k); [PreserveSig] int GetValue(ref PROPERTYKEY k, out PROPVARIANT v); }
[ComImport, Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioClient
{
    [PreserveSig] int Initialize(int mode, uint flags, long dur, long period, ref WAVEFORMATEX f, nint session);
    [PreserveSig] int GetBufferSize(out uint n);
    [PreserveSig] int GetStreamLatency(out long l);
    [PreserveSig] int GetCurrentPadding(out uint n);
    [PreserveSig] int IsFormatSupported(int mode, ref WAVEFORMATEX f, out nint c);
    [PreserveSig] int GetMixFormat(out nint f);
    [PreserveSig] int GetDevicePeriod(out long a, out long b);
    [PreserveSig] int Start();
    [PreserveSig] int Stop();
    [PreserveSig] int Reset();
    [PreserveSig] int SetEventHandle(nint h);
    [PreserveSig] int GetService(ref Guid iid, [MarshalAs(UnmanagedType.IUnknown)] out object o);
}
[ComImport, Guid("C8ADBD64-E71E-48a0-A4DE-185C395CD317"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioCaptureClient
{
    [PreserveSig] int GetBuffer(out nint data, out uint frames, out uint flags, out ulong pos, out ulong qpc);
    [PreserveSig] int ReleaseBuffer(uint n);
    [PreserveSig] int GetNextPacketSize(out uint n);
}
