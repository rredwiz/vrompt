pub fn now() -> String {
    unsafe {
        let (mut t, mut b) = (std::mem::zeroed(), [0u8; 32]);
        let s = libc::time(std::ptr::null_mut());
        libc::localtime_r(&s, &mut t);
        let n = libc::strftime(b.as_mut_ptr().cast(), b.len(), c"%Y-%m-%d %H:%M:%S".as_ptr(), &t);
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
}

pub fn set_low_priority(low: bool) {
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, if low { 10 } else { 0 }) };
}

pub fn leave_now() -> ! {
    unsafe { libc::_exit(0) }
}

pub fn no_window(_: &mut std::process::Command) {}

/// The Mac shares its graphics card well enough, and full screen there is mostly an ordinary program.
pub fn game_on_screen() -> bool {
    false
}

pub fn quiet_thread() {}

pub fn ready() {}
