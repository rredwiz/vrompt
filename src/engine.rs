//! NVIDIA's Parakeet Unified, the model T3 Code dictates with, on the same engine (transcribe.cpp 0.6.0, MIT): on the graphics
//! card if it can, else on the processor. The engine is a library fetched next to the models, not part of this program.
use crate::words::Word;
use libloading::{Library, Symbol};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;

type R<T> = Result<T, String>;

#[repr(C)]
struct LoadParams { size: u64, backend: c_int, device: *const c_void, no_mmap: u8, metadata_only: u8 }
#[repr(C)]
struct SessionParams { size: u64, threads: c_int, kv: c_int, context: c_int }
#[repr(C)]
struct RunParams {
    size: u64, task: c_int, timestamps: c_int, pnc: c_int, itn: c_int, diarize: c_int,
    language: *const c_char, target_language: *const c_char, keep_tags: u8, family: *const c_void, drafts: c_int,
    vocabulary: *const *const c_char, vocabulary_count: c_int, prompt: *const c_char, prefix: *const c_char, style: c_int,
}
#[repr(C)]
struct WordInfo { size: u64, t0: i64, t1: i64, segment: c_int, token: c_int, tokens: c_int, text: *const c_char }

pub struct Engine {
    lib: Library,
    model: *mut c_void,
    session: *mut c_void,
    words: Vec<CString>,
    pub backend: String,
}
// One thread at a time uses it, whichever that is.
unsafe impl Send for Engine {}

extern "C" fn quiet(_: c_int, _: *const c_char, _: *mut c_void) {}

macro_rules! call {
    ($lib:expr, $name:literal, fn($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f: Symbol<unsafe extern "C" fn($($t),*) -> $r> = unsafe { $lib.get($name) }.map_err(|e| e.to_string())?;
        unsafe { f($($a),*) }
    }};
}

fn check(status: c_int, what: &str) -> R<()> {
    if status == 0 { Ok(()) } else { Err(format!("parakeet {what}: status {status}")) }
}

impl Engine {
    pub fn library() -> &'static str {
        if cfg!(windows) { "transcribe.dll" } else if cfg!(target_os = "macos") { "libtranscribe.dylib" } else { "libtranscribe.so" }
    }

    pub fn load(dir: &Path, file: &Path, graphics_card: bool, words: &[String]) -> R<Engine> {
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

        call!(lib, b"transcribe_log_set", fn(extern "C" fn(c_int, *const c_char, *mut c_void), *mut c_void) -> (), quiet, std::ptr::null_mut());
        for (which, size) in [(0, size_of::<LoadParams>()), (1, size_of::<SessionParams>()), (2, size_of::<RunParams>()), (7, size_of::<WordInfo>())] {
            if call!(lib, b"transcribe_abi_struct_size", fn(c_int) -> usize, which) != size {
                return Err("this engine is another version".into());
            }
        }
        let text = |p: &Path| CString::new(p.to_string_lossy().as_bytes()).map_err(|e| e.to_string());
        check(call!(lib, b"transcribe_init_backends", fn(*const c_char) -> c_int, text(dir)?.as_ptr()), "engine")?;
        // 3 is Vulkan, 2 Metal, 1 the processor.
        let card = if cfg!(target_os = "macos") { 2 } else { 3 };
        let mut l: LoadParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_model_load_params_init", fn(*mut LoadParams) -> (), &mut l);
        l.backend = if graphics_card { card } else { 1 };
        let mut model = std::ptr::null_mut();
        check(call!(lib, b"transcribe_model_load_file", fn(*const c_char, *const LoadParams, *mut *mut c_void) -> c_int, text(file)?.as_ptr(), &l, &mut model), "model")?;
        let mut s: SessionParams = unsafe { std::mem::zeroed() };
        call!(lib, b"transcribe_session_params_init", fn(*mut SessionParams) -> (), &mut s);
        s.threads = if graphics_card { 1 } else { 3 };
        let mut session = std::ptr::null_mut();
        check(call!(lib, b"transcribe_session_init", fn(*mut c_void, *const SessionParams, *mut *mut c_void) -> c_int, model, &s, &mut session), "session")?;
        let b = call!(lib, b"transcribe_model_backend", fn(*mut c_void) -> *const c_char, model);
        let backend = if b.is_null() { String::new() } else { unsafe { CStr::from_ptr(b) }.to_string_lossy().into_owned() };
        let words = words.iter().filter_map(|w| CString::new(w.trim()).ok()).filter(|w| !w.is_empty()).collect();
        Ok(Engine { lib, model, session, words, backend })
    }

    /// 16 kHz mono sound to words, with times from its start.
    pub fn run(&mut self, pcm: &[f32]) -> R<Vec<Word>> {
        let mut r: RunParams = unsafe { std::mem::zeroed() };
        call!(self.lib, b"transcribe_run_params_init", fn(*mut RunParams) -> (), &mut r);
        let list: Vec<*const c_char> = self.words.iter().map(|w| w.as_ptr()).collect();
        r.timestamps = 3; // words
        if !list.is_empty() {
            (r.vocabulary, r.vocabulary_count) = (list.as_ptr(), list.len() as c_int);
        }
        check(call!(self.lib, b"transcribe_run", fn(*mut c_void, *const f32, c_int, *const RunParams) -> c_int, self.session, pcm.as_ptr(), pcm.len() as c_int, &r), "run")?;
        let n = call!(self.lib, b"transcribe_n_words", fn(*mut c_void) -> c_int, self.session);
        let mut out = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            let mut w: WordInfo = unsafe { std::mem::zeroed() };
            call!(self.lib, b"transcribe_word_init", fn(*mut WordInfo) -> (), &mut w);
            if call!(self.lib, b"transcribe_get_word", fn(*mut c_void, c_int, *mut WordInfo) -> c_int, self.session, i, &mut w) != 0 || w.text.is_null() {
                continue;
            }
            // The model can say a bare "start of a word" (token 941) with nothing behind it; the engine hands that out as a word
            // without text.
            let text = unsafe { CStr::from_ptr(w.text) }.to_string_lossy().trim().to_string();
            if !text.is_empty() {
                out.push(Word { at: w.t0 as f64 / 1000.0, end: w.t1 as f64 / 1000.0, text });
            }
        }
        Ok(out)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_session_free") { f(self.session) }
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_model_free") { f(self.model) }
        }
    }
}
