//! Access to the microphone. macOS asks the user once; without permission recording is silent
//! instead of failing, so the answer has to be checked first.

#[cfg(target_os = "macos")]
pub const DENIED: &str =
    "Rustymatter may not use the microphone. Allow it in System Settings → Privacy & Security → Microphone.";
#[cfg(target_os = "windows")]
pub const DENIED: &str = "Rustymatter may not use the microphone. Allow it in Settings → Privacy & security → Microphone.";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const DENIED: &str = "No permission to use the microphone.";

/// Calls `done(allowed)`, right away or after the user answered (on another thread).
#[cfg(not(target_os = "macos"))]
pub fn microphone(done: impl Fn(bool) + Send + 'static) {
    done(true);
}

#[cfg(target_os = "macos")]
pub fn microphone(done: impl Fn(bool) + Send + 'static) {
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSBundle, NSString, ns_string};

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: &'static NSString;
    }
    // AVAuthorizationStatus
    const NOT_DETERMINED: isize = 0;
    const AUTHORIZED: isize = 3;

    let capture: &AnyClass = class!(AVCaptureDevice);
    // SAFETY: a constant of the linked framework.
    let audio = unsafe { AVMediaTypeAudio };
    // SAFETY: +authorizationStatusForMediaType: takes an NSString and returns an NSInteger enum.
    let status: isize = unsafe { msg_send![capture, authorizationStatusForMediaType: audio] };
    if status != NOT_DETERMINED {
        return done(status == AUTHORIZED);
    }
    // Asking without the usage text in Info.plist kills the process: an unbundled development
    // build relies on the permission of the terminal it was started from.
    // SAFETY: -objectForInfoDictionaryKey: takes an NSString and returns an object or nil.
    let usage: Option<objc2::rc::Retained<AnyObject>> = unsafe {
        msg_send![&NSBundle::mainBundle(), objectForInfoDictionaryKey: ns_string!("NSMicrophoneUsageDescription")]
    };
    if usage.is_none() {
        return done(true);
    }
    let handler = block2::RcBlock::new(move |granted: Bool| done(granted.as_bool()));
    // SAFETY: the handler has the documented signature, void (^)(BOOL), and is copied by the callee.
    unsafe {
        let _: () = msg_send![capture, requestAccessForMediaType: audio, completionHandler: &*handler];
    }
}

#[cfg(test)]
mod tests {
    /// Unbundled, this never shows the system's question.
    #[test]
    fn answers_right_away() {
        let (tx, rx) = std::sync::mpsc::channel();
        super::microphone(move |ok| tx.send(ok).unwrap());
        assert!(rx.try_recv().is_ok());
    }
}
