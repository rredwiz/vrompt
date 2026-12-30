//! NVIDIA Parakeet Unified EN 0.6B and Silero VAD v6.2 on transcribe.cpp 0.6.0 (MIT) — the exact same speech stack T3 Code uses.
//! Supports both full-attention offline transcription (with word timestamps) and native buffered streaming for live captions,
//! plus native Silero VAD v6.2 frame probabilities and segmentation.
use crate::words::Word;
use libloading::{Library, Symbol};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

type R<T> = Result<T, String>;

#[repr(C)]
struct LoadParams {
    size: u64,
    backend: c_int,
    device: *const c_void,
    no_mmap: u8,
    metadata_only: u8,
}

#[repr(C)]
struct SessionParams {
    size: u64,
    threads: c_int,
    kv: c_int,
    context: i32,
}

#[repr(C)]
struct RunParams {
    size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_tags: u8,
    family: *const c_void,
    drafts: i32,
    vocabulary: *const *const c_char,
    vocabulary_count: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    style: c_int,
}

#[repr(C)]
struct StreamParams {
    size: u64,
    family: *const c_void,
    commit_policy: c_int,
    stable_prefix_agreement_n: u32,
}

#[repr(C)]
struct StreamUpdate {
    size: u64,
    result_changed: u8,
    is_final: u8,
    revision: i32,
    input_received_ms: i64,
    audio_committed_ms: i64,
    buffered_ms: i64,
    committed_changed: u8,
    tentative_changed: u8,
}

#[repr(C)]
struct StreamText {
    size: u64,
    full_text: *const c_char,
    full_text_bytes: u64,
    committed_text: *const c_char,
    committed_text_bytes: u64,
    tentative_text: *const c_char,
    tentative_text_bytes: u64,
    raw_tentative_start_bytes: u64,
}

#[repr(C)]
struct ExtHeader {
    size: u64,
    kind: u32,
}

#[repr(C)]
struct ParakeetBufferedStreamExt {
    ext: ExtHeader,
    left_ms: i32,
    chunk_ms: i32,
    right_ms: i32,
}

#[repr(C)]
struct WordInfo {
    size: u64,
    t0: i64,
    t1: i64,
    segment: c_int,
    token: c_int,
    tokens: c_int,
    text: *const c_char,
}

#[repr(C)]
struct VadInfo {
    size: u64,
    sample_rate: i32,
    frame_samples: i32,
}

#[repr(C)]
struct VadSessionParams {
    size: u64,
    n_threads: i32,
}

#[repr(C)]
struct VadParams {
    size: u64,
    threshold: f64,
    neg_threshold: f64,
    min_speech_ms: i32,
    min_silence_ms: i32,
    speech_pad_ms: i32,
    max_speech_ms: i32,
}

#[repr(C)]
struct VadResult {
    size: u64,
    n_probs: i32,
    first_frame: i64,
    n_segments: i32,
}

#[repr(C)]
struct VadSegment {
    size: u64,
    start_sample: i64,
    end_sample: i64,
}

const TRANSCRIBE_LOG_WARN: c_int = 2;
const TRANSCRIBE_LOG_ERROR: c_int = 3;
const TRANSCRIBE_EXT_SLOT_STREAM: c_int = 1;
const TRANSCRIBE_EXT_KIND_PARAKEET_BUFFERED_STREAM: u32 = 0x53424B50; // 'PKBS'
const TRANSCRIBE_STREAM_COMMIT_STABLE_PREFIX: c_int = 2;

extern "C" fn log_callback(level: c_int, msg: *const c_char, _: *mut c_void) {
    if level != TRANSCRIBE_LOG_WARN && level != TRANSCRIBE_LOG_ERROR {
        return;
    }
    if msg.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let tag = if level == TRANSCRIBE_LOG_ERROR { "error" } else { "warn" };
        crate::settings::log(&format!("transcribe.cpp [{tag}]: {trimmed}"));
    }
}

macro_rules! call {
    ($lib:expr, $name:literal, fn($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f: Symbol<unsafe extern "C" fn($($t),*) -> $r> = unsafe { $lib.get($name) }.map_err(|e| e.to_string())?;
        unsafe { f($($a),*) }
    }};
}

fn check(lib: &Library, status: c_int, what: &str) -> R<()> {
    if status == 0 {
        return Ok(());
    }
    let detail = unsafe {
        lib.get::<unsafe extern "C" fn(c_int) -> *const c_char>(b"transcribe_status_string")
            .ok()
            .map(|f| f(status))
            .filter(|p| !p.is_null())
            .map(|p| CStr::from_ptr(p).to_string_lossy().into_owned())
    };
    match detail {
        Some(s) => Err(format!("parakeet {what}: {s} ({status})")),
        None => Err(format!("parakeet {what}: status {status}")),
    }
}

fn cpath(p: &Path) -> R<CString> {
    CString::new(p.to_string_lossy().as_bytes()).map_err(|e| e.to_string())
}

/// Shared loaded transcribe.cpp library with backends initialized once per process.
pub struct Runtime {
    lib: Library,
}

unsafe impl Send for Runtime {}
unsafe impl Sync for Runtime {}

impl Runtime {
    pub fn library() -> &'static str {
        if cfg!(windows) {
            "transcribe.dll"
        } else if cfg!(target_os = "macos") {
            "libtranscribe.dylib"
        } else {
            "libtranscribe.so"
        }
    }

    pub fn open(dir: &Path) -> R<Arc<Runtime>> {
        let path = dir.join(Self::library());
        #[cfg(windows)]
        let lib: Library = unsafe {
            use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library as W};
            W::load_with_flags(&path, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR)
        }
        .map_err(|e| format!("engine {}: {e}", path.display()))?
        .into();
        #[cfg(not(windows))]
        let lib = unsafe { Library::new(&path) }.map_err(|e| format!("engine {}: {e}", path.display()))?;

        call!(lib, b"transcribe_log_set", fn(extern "C" fn(c_int, *const c_char, *mut c_void), *mut c_void) -> (), log_callback, std::ptr::null_mut());

        for (which, size, name) in [
            (0, size_of::<LoadParams>(), "LoadParams"),
            (1, size_of::<SessionParams>(), "SessionParams"),
            (2, size_of::<RunParams>(), "RunParams"),
            (3, size_of::<StreamParams>(), "StreamParams"),
            (7, size_of::<WordInfo>(), "WordInfo"),
            (9, size_of::<StreamUpdate>(), "StreamUpdate"),
            (10, size_of::<StreamText>(), "StreamText"),
            (24, size_of::<VadInfo>(), "VadInfo"),
            (25, size_of::<VadSessionParams>(), "VadSessionParams"),
            (26, size_of::<VadParams>(), "VadParams"),
            (27, size_of::<VadResult>(), "VadResult"),
            (28, size_of::<VadSegment>(), "VadSegment"),
        ] {
            let got = call!(lib, b"transcribe_abi_struct_size", fn(c_int) -> usize, which);
            if got != size {
                return Err(format!("transcribe.cpp ABI mismatch on {name}: expected {size}, library reports {got}"));
            }
        }
        check(&lib, call!(lib, b"transcribe_init_backends", fn(*const c_char) -> c_int, cpath(dir)?.as_ptr()), "init backends")?;
        Ok(Arc::new(Runtime { lib }))
    }
}

/// Parakeet Unified EN 0.6B transcription engine (offline + native buffered streaming).
pub struct Engine {
    rt: Arc<Runtime>,
    model: *mut c_void,
    session: *mut c_void,
    words: Vec<CString>,
    lang: CString,
    pub backend: String,
    pub gpu: bool,
    streaming: bool,
}

unsafe impl Send for Engine {}

impl Engine {
    pub fn library() -> &'static str {
        Runtime::library()
    }

    pub fn load(rt: Arc<Runtime>, file: &Path, words: &[String]) -> R<Engine> {
        // 2 = Metal (macOS), 3 = Vulkan (Windows), 1 = CPU.
        let card = if cfg!(target_os = "macos") { 2 } else { 3 };
        match Self::load_backend(rt.clone(), file, card, true, words) {
            Ok(e) => Ok(e),
            Err(e) => {
                crate::settings::log(&format!("speech: GPU backend unavailable ({e}), using CPU"));
                Self::load_backend(rt, file, 1, false, words)
            }
        }
    }

    fn load_backend(rt: Arc<Runtime>, file: &Path, backend_id: c_int, gpu: bool, words: &[String]) -> R<Engine> {
        let lib = &rt.lib;
        let mut l: LoadParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_model_load_params_init", fn(*mut LoadParams) -> (), &mut l);
        l.backend = backend_id;
        let mut model = std::ptr::null_mut();
        check(
            lib,
            call!(lib, b"transcribe_model_load_file", fn(*const c_char, *const LoadParams, *mut *mut c_void) -> c_int, cpath(file)?.as_ptr(), &l, &mut model),
            "model load",
        )?;
        let mut s: SessionParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_session_params_init", fn(*mut SessionParams) -> (), &mut s);
        // 0 = library picks optimal thread count on CPU; 1 thread suffices when compute is on GPU.
        s.threads = if gpu { 1 } else { 0 };
        let mut session = std::ptr::null_mut();
        if let Err(e) = check(
            lib,
            call!(lib, b"transcribe_session_init", fn(*mut c_void, *const SessionParams, *mut *mut c_void) -> c_int, model, &s, &mut session),
            "session init",
        ) {
            let _ = call!(lib, b"transcribe_model_free", fn(*mut c_void) -> (), model);
            return Err(e);
        }
        let b = call!(lib, b"transcribe_model_backend", fn(*mut c_void) -> *const c_char, model);
        let backend = if b.is_null() { String::new() } else { unsafe { CStr::from_ptr(b) }.to_string_lossy().into_owned() };
        let words = words.iter().filter_map(|w| CString::new(w.trim()).ok()).filter(|w| !w.is_empty()).collect();
        let lang = CString::new("en").unwrap();
        let is_gpu = gpu && !backend.eq_ignore_ascii_case("cpu");
        Ok(Engine { rt, model, session, words, lang, backend, gpu: is_gpu, streaming: false })
    }

    /// Offline full-attention transcription (up to 120s full attention, [256, 256] local window beyond).
    /// Takes 16 kHz mono float32 PCM and returns words with timestamps relative to `pcm[0]`.
    pub fn run(&mut self, pcm: &[f32]) -> R<Vec<Word>> {
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        self.stream_reset();
        let lib = &self.rt.lib;
        let mut r: RunParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_run_params_init", fn(*mut RunParams) -> (), &mut r);
        let list: Vec<*const c_char> = self.words.iter().map(|w| w.as_ptr()).collect();
        r.timestamps = 3; // TRANSCRIBE_TIMESTAMPS_WORD
        r.language = self.lang.as_ptr();
        if !list.is_empty() {
            r.vocabulary = list.as_ptr();
            r.vocabulary_count = list.len() as i32;
        }
        check(
            lib,
            call!(lib, b"transcribe_run", fn(*mut c_void, *const f32, c_int, *const RunParams) -> c_int, self.session, pcm.as_ptr(), pcm.len() as c_int, &r),
            "run",
        )?;
        let n = call!(lib, b"transcribe_n_words", fn(*mut c_void) -> c_int, self.session);
        let mut out = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            let mut w: WordInfo = unsafe { std::mem::zeroed() };
            call!(lib, b"transcribe_word_init", fn(*mut WordInfo) -> (), &mut w);
            if call!(lib, b"transcribe_get_word", fn(*mut c_void, c_int, *mut WordInfo) -> c_int, self.session, i, &mut w) != 0 || w.text.is_null() {
                continue;
            }
            let text = unsafe { CStr::from_ptr(w.text) }.to_string_lossy().trim().to_string();
            if !text.is_empty() {
                out.push(Word { at: w.t0 as f64 / 1000.0, end: w.t1 as f64 / 1000.0, text });
            }
        }
        Ok(out)
    }

    /// Starts native buffered streaming on Parakeet Unified for live captions in the pill.
    pub fn stream_begin(&mut self) -> R<()> {
        self.stream_reset();
        let lib = &self.rt.lib;
        let mut r: RunParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_run_params_init", fn(*mut RunParams) -> (), &mut r);
        r.timestamps = 0; // NONE — fastest for live display
        r.language = self.lang.as_ptr();

        let mut sp: StreamParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_stream_params_init", fn(*mut StreamParams) -> (), &mut sp);
        sp.commit_policy = TRANSCRIBE_STREAM_COMMIT_STABLE_PREFIX;

        let accepts = call!(
            lib,
            b"transcribe_model_accepts_ext_kind",
            fn(*mut c_void, u32, c_int) -> bool,
            self.model,
            TRANSCRIBE_EXT_KIND_PARAKEET_BUFFERED_STREAM,
            TRANSCRIBE_EXT_SLOT_STREAM
        );
        let mut ext: ParakeetBufferedStreamExt = unsafe { std::mem::zeroed() };
        if accepts {
            call!(lib, b"transcribe_parakeet_buffered_stream_ext_init", fn(*mut ParakeetBufferedStreamExt) -> (), &mut ext);
            // GPU: (70, 7, 7) = 5.60s / 0.56s / 0.56s (1.40% WER, ~1.1s latency, low GPU duty cycle).
            // CPU: (70, 13, 13) = 5.60s / 1.04s / 1.04s (1.44% WER, lowest CPU overhead).
            ext.left_ms = 5600;
            ext.chunk_ms = if self.gpu { 560 } else { 1040 };
            ext.right_ms = if self.gpu { 560 } else { 1040 };
            sp.family = (&raw const ext).cast();
        }
        check(
            lib,
            call!(lib, b"transcribe_stream_begin", fn(*mut c_void, *const RunParams, *const StreamParams) -> c_int, self.session, &r, &sp),
            "stream_begin",
        )?;
        self.streaming = true;
        Ok(())
    }

    /// Feeds 16 kHz mono float32 PCM into the active live stream; returns the updated live text if changed.
    pub fn stream_feed(&mut self, pcm: &[f32]) -> R<Option<String>> {
        if pcm.is_empty() {
            return Ok(None);
        }
        if !self.streaming {
            self.stream_begin()?;
        }
        let lib = &self.rt.lib;
        let mut upd: StreamUpdate = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_stream_update_init", fn(*mut StreamUpdate) -> (), &mut upd);
        let status = call!(
            lib,
            b"transcribe_stream_feed",
            fn(*mut c_void, *const f32, c_int, *mut StreamUpdate) -> c_int,
            self.session,
            pcm.as_ptr(),
            pcm.len() as c_int,
            &mut upd
        );
        if status != 0 {
            self.streaming = false;
            check(lib, status, "stream_feed")?;
        }
        if upd.result_changed == 0 {
            return Ok(None);
        }
        let mut txt: StreamText = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_stream_text_init", fn(*mut StreamText) -> (), &mut txt);
        check(lib, call!(lib, b"transcribe_stream_get_text", fn(*mut c_void, *mut StreamText) -> c_int, self.session, &mut txt), "stream_get_text")?;
        if txt.full_text.is_null() {
            return Ok(None);
        }
        Ok(Some(unsafe { CStr::from_ptr(txt.full_text) }.to_string_lossy().trim().to_string()))
    }

    pub fn stream_reset(&mut self) {
        if !self.streaming {
            return;
        }
        self.streaming = false;
        unsafe {
            if let Ok(f) = self.rt.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_stream_reset") {
                f(self.session);
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self.rt.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_session_free") {
                f(self.session);
            }
            if let Ok(f) = self.rt.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_model_free") {
                f(self.model);
            }
        }
    }
}

/// Silero VAD v6.2 running on transcribe.cpp (CPU, ~1600x real-time).
pub struct Vad {
    rt: Arc<Runtime>,
    model: *mut c_void,
    session: *mut c_void,
    pub frame_samples: usize,
}

unsafe impl Send for Vad {}

impl Vad {
    pub fn load(rt: Arc<Runtime>, file: &Path) -> R<Vad> {
        let lib = &rt.lib;
        let mut l: LoadParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_model_load_params_init", fn(*mut LoadParams) -> (), &mut l);
        l.backend = 1; // CPU (tiny 1.2 MB RNN, fastest on CPU)
        let mut model = std::ptr::null_mut();
        check(
            lib,
            call!(lib, b"transcribe_model_load_file", fn(*const c_char, *const LoadParams, *mut *mut c_void) -> c_int, cpath(file)?.as_ptr(), &l, &mut model),
            "vad load",
        )?;
        let mut info: VadInfo = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_vad_info_init", fn(*mut VadInfo) -> (), &mut info);
        if let Err(e) = check(lib, call!(lib, b"transcribe_vad_get_info", fn(*mut c_void, *mut VadInfo) -> c_int, model, &mut info), "vad info") {
            let _ = call!(lib, b"transcribe_model_free", fn(*mut c_void) -> (), model);
            return Err(e);
        }
        let mut sp: VadSessionParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_vad_session_params_init", fn(*mut VadSessionParams) -> (), &mut sp);
        sp.n_threads = 1;
        let mut session = std::ptr::null_mut();
        if let Err(e) = check(
            lib,
            call!(lib, b"transcribe_vad_session_init", fn(*mut c_void, *const VadSessionParams, *mut *mut c_void) -> c_int, model, &sp, &mut session),
            "vad session",
        ) {
            let _ = call!(lib, b"transcribe_model_free", fn(*mut c_void) -> (), model);
            return Err(e);
        }
        Ok(Vad { rt, model, session, frame_samples: info.frame_samples.max(1) as usize })
    }

    /// Feeds 16 kHz mono float32 PCM and returns one speech probability (0..1) per newly completed frame (512 samples = 32 ms).
    pub fn stream_feed(&mut self, pcm: &[f32]) -> R<Vec<f32>> {
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        let lib = &self.rt.lib;
        check(
            lib,
            call!(lib, b"transcribe_vad_stream_feed", fn(*mut c_void, *const f32, c_int) -> c_int, self.session, pcm.as_ptr(), pcm.len() as c_int),
            "vad feed",
        )?;
        let mut res: VadResult = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_vad_result_init", fn(*mut VadResult) -> (), &mut res);
        check(lib, call!(lib, b"transcribe_vad_get_result", fn(*mut c_void, *mut VadResult) -> c_int, self.session, &mut res), "vad result")?;
        if res.n_probs <= 0 {
            return Ok(Vec::new());
        }
        let p = call!(lib, b"transcribe_vad_probs", fn(*mut c_void) -> *const f32, self.session);
        if p.is_null() {
            return Ok(Vec::new());
        }
        Ok(unsafe { std::slice::from_raw_parts(p, res.n_probs as usize) }.to_vec())
    }

    /// Flushes any remaining partial frame at end of stream.
    pub fn stream_flush(&mut self) -> R<Vec<f32>> {
        let lib = &self.rt.lib;
        check(lib, call!(lib, b"transcribe_vad_stream_flush", fn(*mut c_void) -> c_int, self.session), "vad flush")?;
        let mut res: VadResult = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_vad_result_init", fn(*mut VadResult) -> (), &mut res);
        check(lib, call!(lib, b"transcribe_vad_get_result", fn(*mut c_void, *mut VadResult) -> c_int, self.session, &mut res), "vad flush result")?;
        if res.n_probs <= 0 {
            return Ok(Vec::new());
        }
        let p = call!(lib, b"transcribe_vad_probs", fn(*mut c_void) -> *const f32, self.session);
        if p.is_null() {
            return Ok(Vec::new());
        }
        Ok(unsafe { std::slice::from_raw_parts(p, res.n_probs as usize) }.to_vec())
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self.rt.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_vad_session_free") {
                f(self.session);
            }
            if let Ok(f) = self.rt.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_model_free") {
                f(self.model);
            }
        }
    }
}
