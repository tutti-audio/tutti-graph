//! The yield of a waiting caller on Linux and Android.

/// Gives the processor up once.
pub(crate) fn yield_once() {
    crate::sync::yield_now();
}
