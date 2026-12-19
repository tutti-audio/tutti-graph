//! A platform with no thread priority the graph knows how to ask for.

/// Always `false`: there is no priority to ask for.
pub(crate) fn request_realtime() -> bool {
    false
}
