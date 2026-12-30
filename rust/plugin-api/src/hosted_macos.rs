/// The plugin reads Buddy frames on stdin instead of running an AppKit event loop.
pub(crate) fn hosted_frame(focused: bool) {
    use objc2_core_foundation::{CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};

    use objc2_game_controller::GCController;
    if objc2::MainThreadMarker::new().is_none() {
        return;
    }
    objc2::rc::autoreleasepool(|_| {
        // Buddy owns the foreground window. Only accept events while it delegates input.
        if objc2::available!(macos = 11.3) {
            // SAFETY: The hosted renderer runs on the main thread.
            unsafe {
                if GCController::shouldMonitorBackgroundEvents() != focused {
                    GCController::setShouldMonitorBackgroundEvents(focused);
                }
            }
        }

        // Bound callback processing even with a continuous stream of input.
        // SAFETY: Core Foundation supplies this immutable mode for the process lifetime.
        let mode = unsafe { kCFRunLoopDefaultMode };
        for _ in 0..8 {
            if CFRunLoop::run_in_mode(mode, 0.0, true) != CFRunLoopRunResult::HandledSource {
                break;
            }
        }
    });
}
