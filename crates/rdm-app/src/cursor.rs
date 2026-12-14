//! Hiding the system pointer over a session, where the remote computer's own pointer is
//! drawn into the picture. GPUI has no hidden cursor style, so this calls the OS.

/// Hides or shows the system pointer for this app. Calls must stay balanced: the OS counts
/// them, so the caller tracks its own state and only sends changes.
#[cfg(target_os = "macos")]
pub fn set_hidden(hidden: bool) {
    if hidden {
        objc2_app_kit::NSCursor::hide();
    } else {
        objc2_app_kit::NSCursor::unhide();
    }
}

/// Not done on this platform yet: both pointers show.
#[cfg(not(target_os = "macos"))]
pub fn set_hidden(_hidden: bool) {}
