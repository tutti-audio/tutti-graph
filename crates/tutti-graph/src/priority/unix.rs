//! Unix: the first-in, first-out real-time policy at its highest priority.

use thread_priority::{
    RealtimeThreadSchedulePolicy, ThreadPriority, ThreadSchedulePolicy,
    set_thread_priority_and_policy, thread_native_id,
};

/// Asks for real-time priority for the calling thread; `false` when the system refuses it, as it
/// does for a process without the right to.
pub(crate) fn request_realtime() -> bool {
    set_thread_priority_and_policy(
        thread_native_id(),
        ThreadPriority::Max,
        ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo),
    )
    .is_ok()
}
