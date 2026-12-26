//! What macOS lets this program do. Only the user can change that, in the system settings.
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::*;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

pub fn screen() -> bool { CGPreflightScreenCaptureAccess() }

/// Shows the system's own question the first time, and puts the program on the list in the settings.
pub fn ask_screen() { CGRequestScreenCaptureAccess(); }

fn status() -> AVAuthorizationStatus {
    unsafe { AVMediaTypeAudio.map_or(AVAuthorizationStatus::Denied, |t| AVCaptureDevice::authorizationStatusForMediaType(t)) }
}

/// False only once somebody said no.
pub fn microphone() -> bool { !matches!(status(), AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted) }

/// The same, but asks if nobody has decided yet, and waits for the answer.
pub fn ask_microphone() -> bool {
    if status() != AVAuthorizationStatus::NotDetermined { return microphone() }
    let (tx, rx) = std::sync::mpsc::channel();
    let answer = RcBlock::new(move |ok: Bool| { let _ = tx.send(ok.as_bool()); });
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(AVMediaTypeAudio.unwrap(), &answer) };
    rx.recv().unwrap_or(false)
}

/// For the menu, which runs so long that the system no longer tells it about changes: `vrompt allowed`.
pub fn tell() { println!("{} {}", screen() as u8, microphone() as u8) }
