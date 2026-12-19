//! Windows: the time-critical thread priority.

use thread_priority::{ThreadPriority, set_current_thread_priority};

/// Asks for real-time priority for the calling thread; `false` when the system refuses it.
pub(crate) fn request_realtime() -> bool {
    set_current_thread_priority(ThreadPriority::Max).is_ok()
}
