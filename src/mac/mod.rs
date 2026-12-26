pub mod allowed;
pub mod audio;
pub mod bundle;
pub mod encode;
pub mod eye;
pub mod paint;
pub mod pill;
pub mod record;
pub mod session;
pub mod sheet;
pub mod tray;
pub mod window;

/// The steady clock in 100 ns, the one ScreenCaptureKit and the sound devices put on what they deliver.
pub fn now() -> i64 {
    unsafe extern "C" { safe fn clock_gettime_nsec_np(id: libc::clockid_t) -> u64; }
    (clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) / 100) as i64
}

/// Something that Apple allows to be handed from thread to thread, although the bindings can't know.
pub struct Moved<T>(pub T);
unsafe impl<T> Send for Moved<T> {}
unsafe impl<T> Sync for Moved<T> {}
impl<T> Moved<T> {
    pub fn take(self) -> T { self.0 }
}

/// Somebody waits for this thread.
pub fn brisk_thread() {
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0) };
}
