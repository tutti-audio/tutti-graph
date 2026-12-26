//! Unix: the first-in, first-out real-time policy.

use thread_priority::{
    RealtimeThreadSchedulePolicy, ThreadPriority, ThreadPriorityValue, ThreadSchedulePolicy,
    set_thread_priority_and_policy, thread_native_id,
};

/// The priority a worker asks for, or the policy's highest where that is lower: Linux has 1 to 99,
/// and macOS 15 to 47. It is high, and not the highest of Linux, where a user's limit is often
/// lower than that and a request above the limit is refused.
const PRIORITY: u8 = 70;

/// Asks for real-time priority for the calling thread; `false` when the system refuses it, as it
/// does for a process without the right to.
pub(crate) fn request_realtime() -> bool {
    let policy = ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo);
    let highest = ThreadPriority::max_value_for_policy(policy)
        .ok()
        .and_then(|highest| u8::try_from(highest).ok());
    let Some(priority) =
        highest.and_then(|highest| ThreadPriorityValue::try_from(PRIORITY.min(highest)).ok())
    else {
        return false;
    };
    set_thread_priority_and_policy(
        thread_native_id(),
        ThreadPriority::Crossplatform(priority),
        policy,
    )
    .is_ok()
}
