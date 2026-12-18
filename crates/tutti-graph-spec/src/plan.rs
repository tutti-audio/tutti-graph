//! The draft a compiler makes, the buffers it assigns and the plan the verifier accepts.

use crate::graph::Graph;
use crate::program::{Program, ValueId};
use crate::signal::{AudioSignal, EventSignal, SignalKind, signal_id};
use crate::stages::Stages;
use crate::verify::{self, VerifyError};
use tutti_buffers::ChannelCount;
use tutti_graph_node::Alignment;

signal_id! {
    /// The id of a buffer of signal `K`: its position among the numbered buffers of that signal. The
    /// silence buffer is not among them and has no `BufferId`.
    BufferId
}

/// The buffers of one signal and the buffer of each value.
///
/// A buffer is one buffer of the instance, of one size. The buffers numbered here are the ones a
/// value lives in; the silence buffer, which an input port with no wire reads, is not one of them. It
/// is [`Draft::silence_width`], so no value can be mapped to it: a [`BufferId`] names a numbered buffer
/// only. The silence buffer is never written: it reads as silence for audio and holds no events for events.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Buffers<K: SignalKind> {
    /// The buffer of each value, by [`ValueId`]. A value's buffer has exactly the value's size.
    pub buffer_of_value: Box<[BufferId<K>]>,
    /// The size of each buffer, by [`BufferId`].
    pub buffer_sizes: Box<[K::BufferSize]>,
}

impl<K: SignalKind> Buffers<K> {
    /// Buffers of sizes `buffer_sizes`, in which value `i` lives in the buffer `buffer_of_value[i]`.
    #[must_use]
    pub fn new(
        buffer_of_value: impl IntoIterator<Item = BufferId<K>>,
        buffer_sizes: impl IntoIterator<Item = K::BufferSize>,
    ) -> Self {
        Self {
            buffer_of_value: buffer_of_value.into_iter().collect(),
            buffer_sizes: buffer_sizes.into_iter().collect(),
        }
    }

    /// The slot of what a port reads, in the instance's array of buffers of this signal: slot 0 is
    /// the silence buffer, which `None` (a port with no wire) reads, and the buffer of a value is its
    /// [`BufferId`] plus one. `None` past the last value.
    ///
    /// This is the one place the numbering is written.
    #[must_use]
    pub fn instance_slot(&self, value: Option<ValueId<K>>) -> Option<usize> {
        match value {
            None => Some(0),
            Some(value) => {
                let buffer = self.buffer_of_value.get(value.get() as usize)?;
                (buffer.get() as usize).checked_add(1)
            }
        }
    }
}

/// What a compiler makes of a [`Graph`]: the program, where its values live and in which order its
/// tasks run. Plain data that nothing trusts; a [`Plan`] is a draft that [`Plan::verify`] accepted.
///
/// It has no behaviour and no sample type. Its fields carry no promise by themselves:
/// [`Plan::verify`] is what checks that they agree with one another and with the `Graph`, and the
/// audio side runs only a [`Plan`].
///
/// The struct is `#[non_exhaustive]`: the compiler builds one with [`new`](Self::new), and a later
/// field is no break for it. The fields stay public to read and to change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Draft {
    /// The ops, values and delays.
    pub program: Program,
    /// Where each stage of the tasks ends.
    pub stages: Stages,
    /// The audio buffers, by interval colouring over the stages.
    pub audio: Buffers<AudioSignal>,
    /// The event buffers.
    pub events: Buffers<EventSignal>,
    /// The width of the silence buffer for audio, as wide as the widest input port or output that
    /// reads it. The silence buffer for events is empty and has no size.
    pub silence_width: ChannelCount,
    /// The output alignment `A`: the largest arrival over the outputs, the one latency of the
    /// graph. Every output is delayed to it.
    pub alignment: Alignment,
}

impl Draft {
    /// The draft of `program` with its `audio` and `events` buffers and the width `silence_width` of the silence
    /// audio buffer, ordered by `stages`, for the output alignment `alignment`.
    #[must_use]
    pub const fn new(
        program: Program,
        stages: Stages,
        audio: Buffers<AudioSignal>,
        events: Buffers<EventSignal>,
        silence_width: ChannelCount,
        alignment: Alignment,
    ) -> Self {
        Self {
            program,
            stages,
            audio,
            events,
            silence_width,
            alignment,
        }
    }
}

/// A [`Draft`] the verifier accepted. The only way to make one is [`Plan::verify`]: a draft is
/// unchecked, a plan is a draft that passed.
///
/// There is no `From`, `Default` or `Deserialize`, and the draft inside is offered only by
/// reference, through [`draft`](Self::draft). Any `Plan` that exists has passed the checks,
/// whichever code built the draft.
///
/// When it is accepted, every id is in range; every value has one writer; the program has one
/// `Process` for each node of the `Graph`; every port's size, and every buffer's, agrees with the
/// declarations; every read follows its write by the stages' own order; values that share a buffer
/// have disjoint stage intervals; and every `Process`'s arrival, every delay's length and the
/// alignment equal what the `Graph`'s wires and declarations give.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan(Draft);

impl Plan {
    /// Checks `draft` against `graph` and wraps it if every check holds.
    ///
    /// The checks run in order and the first to fail is the error: well-formedness, then order, then
    /// storage, then timing. Ordering and storage are decided from the stages alone: a task's stage is the
    /// position of its group in the stages, and a value is live from the stage of its writer to
    /// the last stage of a reader, or to one past the last stage if it is an output's value. Time is
    /// linear in the size of the draft.
    ///
    /// # Errors
    ///
    /// [`VerifyError`], naming the check that failed and the ops or values involved.
    pub fn verify(graph: &Graph, draft: Draft) -> Result<Self, VerifyError> {
        verify::check(graph, &draft)?;
        Ok(Self(draft))
    }

    /// The draft.
    #[must_use]
    pub const fn draft(&self) -> &Draft {
        &self.0
    }
}
