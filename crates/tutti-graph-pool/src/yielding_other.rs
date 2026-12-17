//! A waiting caller elsewhere only spins.

/// Does nothing: the caller keeps spinning.
pub(crate) fn yield_once() {}
