pub mod audio;
pub mod encode;
pub mod paint;
pub mod pill;
pub mod record;
pub mod session;
pub mod sheet;
pub mod tray;
pub mod window;

/// The steady clock in 100 ns.
pub fn now() -> i64 {
    use std::sync::OnceLock;
    use windows::Win32::System::Performance::*;
    static F: OnceLock<i64> = OnceLock::new();
    let f = *F.get_or_init(|| { let mut f = 0; let _ = unsafe { QueryPerformanceFrequency(&mut f) }; f.max(1) });
    let mut t = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    (t as i128 * 10_000_000 / f as i128) as i64
}
