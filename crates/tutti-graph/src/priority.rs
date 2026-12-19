//! The real-time priority a worker the graph starts asks for: one module per platform.

#[cfg(unix)]
#[path = "priority/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "priority/windows.rs"]
mod platform;
#[cfg(not(any(unix, windows)))]
#[path = "priority/other.rs"]
mod platform;

pub(crate) use platform::request_realtime;
