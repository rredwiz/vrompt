using System.Text.Json;
using Microsoft.Win32;

namespace QuickRecord;

/// <summary>settings.json next to the program. There is no window for it; the tray menu changes what matters.</summary>
class Settings
{
    public string Key { get; set; } = "Ctrl+Alt+V";
    public string Folder { get; set; } = @"D:\Recordings";
    public bool ComputerSound { get; set; } = true;
    /// <summary>Names and jargon the recogniser should know.</summary>
    public string[] Words { get; set; } = { "z-fighting", "artifacting" };

    static string FilePath => Path.Combine(AppContext.BaseDirectory, "settings.json");

    public static Settings Load()
    {
        try { return JsonSerializer.Deserialize<Settings>(File.ReadAllText(FilePath)) ?? new(); }
        catch { return new(); }
    }

    public void Save()
    {
        try { File.WriteAllText(FilePath, JsonSerializer.Serialize(this, new JsonSerializerOptions { WriteIndented = true })); } catch { }
    }

    const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    public static bool StartsWithWindows
    {
        get { using var k = Registry.CurrentUser.OpenSubKey(RunKey); return k?.GetValue("QuickRecord") != null; }
        set
        {
            using var k = Registry.CurrentUser.CreateSubKey(RunKey);
            if (value) k.SetValue("QuickRecord", $"\"{Environment.ProcessPath}\" --tray"); else k.DeleteValue("QuickRecord", false);
        }
    }

    /// <summary>"Ctrl+Alt+V" to what RegisterHotKey wants.</summary>
    public (uint mod, uint vk) ParseKey()
    {
        uint mod = 0x4000, vk = 0; // MOD_NOREPEAT
        foreach (var part in Key.Split('+', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries))
        {
            switch (part.ToLowerInvariant())
            {
                case "alt": mod |= 1; break;
                case "ctrl": mod |= 2; break;
                case "shift": mod |= 4; break;
                case "win": mod |= 8; break;
                case "pause": vk = 0x13; break;
                default:
                    if (part.Length == 1) vk = char.ToUpperInvariant(part[0]);
                    else if (part[0] is 'F' or 'f' && uint.TryParse(part[1..], out uint n)) vk = 0x6F + n;
                    break;
            }
        }
        return (mod, vk);
    }
}

static class Log
{
    static readonly System.Diagnostics.Stopwatch since = System.Diagnostics.Stopwatch.StartNew();
    static readonly bool steps = Environment.GetEnvironmentVariable("QR_STEPS") != null;
    public static void Restart() => since.Restart();
    /// <summary>Where the start spends its time; only with QR_STEPS set.</summary>
    public static void Step(string s) { if (steps) Write($"  {since.ElapsedMilliseconds,5} ms {s}"); }
    static readonly object gate = new();
    public static string FilePath => Path.Combine(AppContext.BaseDirectory, "quick-record.log");
    /// <summary>Times and errors only, never what was said.</summary>
    public static void Write(string s)
    {
        lock (gate)
        {
            try
            {
                if (File.Exists(FilePath) && new FileInfo(FilePath).Length > 500_000) File.Delete(FilePath);
                File.AppendAllText(FilePath, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss.fff} [{Environment.ProcessId}] {s}\n");
            }
            catch { }
        }
    }
}
