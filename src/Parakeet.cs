using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace QuickRecord;

/// <summary>
/// NVIDIA's Parakeet Unified, the model T3 Code dictates with, on the same engine (transcribe.cpp 0.6.0, MIT): on the
/// graphics card if it can, else on the processor.
/// </summary>
sealed unsafe class Parakeet : IDisposable
{
    const string Dll = "transcribe";
    [StructLayout(LayoutKind.Sequential)] struct LoadParams { public ulong size; public int backend; public nint device; public byte noMmap, metadataOnly; }
    [StructLayout(LayoutKind.Sequential)] struct SessionParams { public ulong size; public int threads, kv, context; }
    [StructLayout(LayoutKind.Sequential)] struct RunParams { public ulong size; public int task, timestamps, pnc, itn, diarize; public nint language, targetLanguage; public byte keepTags; public nint family; public int drafts; public nint vocabulary; public int vocabularyCount; public nint prompt, prefix; public int style; }
    [StructLayout(LayoutKind.Sequential)] struct WordInfo { public ulong size; public long t0, t1; public int segment, token, tokens; public nint text; }
    [DllImport(Dll)] static extern int transcribe_init_backends([MarshalAs(UnmanagedType.LPUTF8Str)] string dir);
    [DllImport(Dll)] static extern nuint transcribe_abi_struct_size(int which);
    [DllImport(Dll)] static extern void transcribe_log_set(delegate* unmanaged[Cdecl]<int, nint, nint, void> cb, nint user);
    [DllImport(Dll)] static extern void transcribe_model_load_params_init(LoadParams* p);
    [DllImport(Dll)] static extern void transcribe_session_params_init(SessionParams* p);
    [DllImport(Dll)] static extern void transcribe_run_params_init(RunParams* p);
    [DllImport(Dll)] static extern void transcribe_word_init(WordInfo* p);
    [DllImport(Dll)] static extern int transcribe_model_load_file([MarshalAs(UnmanagedType.LPUTF8Str)] string path, LoadParams* p, out nint model);
    [DllImport(Dll)] static extern void transcribe_model_free(nint model);
    [DllImport(Dll)] static extern nint transcribe_model_backend(nint model);
    [DllImport(Dll)] static extern int transcribe_session_init(nint model, SessionParams* p, out nint session);
    [DllImport(Dll)] static extern void transcribe_session_free(nint session);
    [DllImport(Dll)] static extern int transcribe_run(nint session, float* pcm, int n, RunParams* p);
    [DllImport(Dll)] static extern int transcribe_n_words(nint session);
    [DllImport(Dll)] static extern int transcribe_get_word(nint session, int i, WordInfo* w);
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })] static void Quiet(int level, nint msg, nint user) { }

    nint model, session;
    readonly nint vocabulary; readonly int vocabularyCount;
    public string Backend { get; private set; } = "";

    public Parakeet(string engine, string file, bool graphicsCard, IReadOnlyList<string> words)
    {
        try { NativeLibrary.SetDllImportResolver(typeof(Parakeet).Assembly, (n, a, _) => n == Dll ? NativeLibrary.Load(Path.Combine(engine, "transcribe.dll"), a, DllImportSearchPath.UseDllDirectoryForDependencies | DllImportSearchPath.SafeDirectories) : 0); }
        catch (InvalidOperationException) { } // already set by an earlier try
        transcribe_log_set(&Quiet, 0);
        if (transcribe_abi_struct_size(0) != (nuint)sizeof(LoadParams) || transcribe_abi_struct_size(1) != (nuint)sizeof(SessionParams) || transcribe_abi_struct_size(2) != (nuint)sizeof(RunParams) || transcribe_abi_struct_size(7) != (nuint)sizeof(WordInfo))
            throw new Exception("this engine is another version");
        Check(transcribe_init_backends(engine), "engine");
        LoadParams l; transcribe_model_load_params_init(&l); l.backend = graphicsCard ? 3 : 1;
        Check(transcribe_model_load_file(file, &l, out model), "model");
        SessionParams s; transcribe_session_params_init(&s); s.threads = graphicsCard ? 1 : 3;
        Check(transcribe_session_init(model, &s, out session), "session");
        Backend = Marshal.PtrToStringUTF8(transcribe_model_backend(model)) ?? "";
        if (words.Count > 0)
        {
            vocabularyCount = words.Count;
            vocabulary = Marshal.AllocHGlobal(8 * words.Count);
            for (int i = 0; i < words.Count; i++) ((nint*)vocabulary)[i] = Marshal.StringToCoTaskMemUTF8(words[i]);
        }
    }

    public List<(double at, double end, string text)> Run(ReadOnlySpan<float> pcm)
    {
        RunParams r; transcribe_run_params_init(&r);
        r.timestamps = 3; // words
        r.vocabulary = vocabulary; r.vocabularyCount = vocabularyCount;
        fixed (float* p = pcm) Check(transcribe_run(session, p, pcm.Length, &r), "run");
        var words = new List<(double, double, string)>();
        int n = transcribe_n_words(session);
        for (int i = 0; i < n; i++)
        {
            WordInfo w; transcribe_word_init(&w);
            if (transcribe_get_word(session, i, &w) != 0) continue;
            // The model can say a bare "start of a word" (token 941) with nothing behind it. The engine hands that out as a word without text.
            string text = (Marshal.PtrToStringUTF8(w.text) ?? "").Trim();
            if (text.Length > 0) words.Add((w.t0 / 1000.0, w.t1 / 1000.0, text));
        }
        return words;
    }

    static void Check(int status, string what) { if (status != 0) throw new Exception($"parakeet {what}: {status}"); }
    public void Dispose() { if (session != 0) transcribe_session_free(session); if (model != 0) transcribe_model_free(model); session = model = 0; }
}
