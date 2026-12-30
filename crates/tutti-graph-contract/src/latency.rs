//! How the latency of a node can be read.

/// How the delay of a node is read, for [`latency_is_as_declared`](crate::latency_is_as_declared).
///
/// A declaration gives the figure, not how to see it: that depends on what the node does to an
/// impulse.
///
/// # Examples
///
/// A look-ahead limiter passes an impulse through unchanged in time but for its delay, and a
/// linear-phase filter rings on both sides of it:
///
/// ```
/// use tutti_graph_contract::LatencyBy;
///
/// let limiter = LatencyBy::Onset;
/// let filter = LatencyBy::Centre;
/// let oscillator = LatencyBy::NotRead("it has no input");
/// assert!(limiter != filter && filter != oscillator);
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatencyBy {
    /// The first nonzero output sample after an impulse, exactly. For a causal response with a
    /// direct path.
    Onset,
    /// The centre of the response's energy, to within half a frame. For a linear-phase filter or
    /// a transform, which answers before its centre.
    Centre,
    /// As [`Centre`](Self::Centre), on one audio output, from 0, of a node that splits its
    /// input.
    CentreOfOutput(usize),
    /// The group delay of a tone's fundamental. For an oversampled node over a medium that keeps
    /// what an impulse left, such as a hysteresis.
    GroupDelay,
    /// There is no delay to read, for the reason given, such as no audio input.
    NotRead(&'static str),
}
