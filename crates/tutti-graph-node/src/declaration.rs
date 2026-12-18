//! A node's shape: its [`Declaration`], the chain that builds it and the port lists it holds.

use crate::port::{AudioInput, AudioOutput, EventInput, EventOutput, PortIndex, index};
use arrayvec::ArrayVec;
use core::marker::PhantomData;
use tutti_buffers::ChannelMap;
use tutti_units::{Latency, Unit};

/// The most ports of one kind on one side of a node.
///
/// A [`Ports`] list holds at most this many, so a port index, a `u8`, never names one past it.
pub const MAX_PORTS: usize = 64;

/// The most events a port or a value holds in one block, from `1` to `1_048_576`.
///
/// The capacity of an event output is fixed when the node is built and the output refuses a push
/// past it. A value that joins event wires holds the sum of its sources' capacities, which may
/// pass the capacity of any one output but never this ceiling: the graph refuses the wire that
/// would make it. A run of that many events is `1_048_576 * 24` bytes, 24 MiB (an event is a
/// 4-word message and its offset). A plan sizes an event run `Option<EventCapacity>`: `None` is the
/// idle run, which holds no event.
///
/// ```
/// use tutti_graph_node::EventCapacity;
///
/// assert_eq!(EventCapacity::new(256).map(EventCapacity::get), Some(256));
/// assert_eq!(EventCapacity::new(0), None);
/// assert_eq!(EventCapacity::new(EventCapacity::MAX.get() + 1), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Unit)]
#[unit(range(min = 1, max = 1_048_576))]
pub struct EventCapacity(usize);

/// The four kinds of port, each on its one side of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PortKind {
    /// An audio input port.
    AudioInput,
    /// An audio output port.
    AudioOutput,
    /// An event input port.
    EventInput,
    /// An event output port.
    EventOutput,
}

impl core::fmt::Display for PortKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::AudioInput => "audio input",
            Self::AudioOutput => "audio output",
            Self::EventInput => "event input",
            Self::EventOutput => "event output",
        })
    }
}

/// A node asked for more than [`MAX_PORTS`] ports of one kind.
///
/// [`DeclarationBuilder::build`] and the `push` methods of [`Views`](crate::Views) return it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{count} {kind} ports asked for, at most {MAX_PORTS} fit")]
pub struct TooManyPorts {
    /// The kind of port that went past the bound.
    pub kind: PortKind,
    /// How many ports of that kind were asked for.
    pub count: usize,
}

/// [`Ports::indices`] was asked for a count the list does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the node has {found} ports of this kind, {expected} asked for")]
pub struct PortCountError {
    /// The count the caller asked for.
    pub expected: usize,
    /// The count the list holds.
    pub found: usize,
}

/// The ports of one kind on one side of a node, in the order the declaration chain added them.
///
/// `P` is the kind's index type and `V` what a port of that kind states: a [`ChannelMap`] for an
/// audio port, the [`EventCapacity`] for an event output and `()` for an event input. A list holds
/// at most [`MAX_PORTS`] ports.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_units::Latency;
///
/// let declaration = Declaration::new(Latency::ZERO)
///     .audio_input(ChannelMap::MONO)
///     .audio_input(ChannelMap::STEREO)
///     .build()?;
/// let [dry, wet] = declaration.audio_inputs().indices()?;
/// assert_eq!(declaration.audio_inputs().get(dry), Some(&ChannelMap::MONO));
/// assert_eq!(declaration.audio_inputs().get(wet), Some(&ChannelMap::STEREO));
/// assert_eq!(declaration.audio_inputs().iter().count(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ports<P, V> {
    values: ArrayVec<V, MAX_PORTS>,
    kind: PhantomData<fn() -> P>,
}

impl<P, V> Ports<P, V> {
    fn new() -> Self {
        Self {
            values: ArrayVec::new(),
            kind: PhantomData,
        }
    }

    /// The number of ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether the list has no port.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

impl<P: PortIndex, V> Ports<P, V> {
    /// What the port `port` states, or `None` if the list has no port at that position.
    #[must_use]
    pub fn get(&self, port: P) -> Option<&V> {
        self.values.get(port.position())
    }

    /// Every port in order, with what it states.
    #[must_use]
    pub fn iter(&self) -> PortsIter<'_, P, V> {
        PortsIter {
            ports: self.values.iter().zip(0..u8::MAX),
            kind: PhantomData,
        }
    }

    /// The indices of exactly `N` ports, in order.
    ///
    /// # Errors
    ///
    /// [`PortCountError`] when the list does not hold `N` ports.
    pub fn indices<const N: usize>(&self) -> Result<[P; N], PortCountError> {
        if self.values.len() != N {
            return Err(PortCountError {
                expected: N,
                found: self.values.len(),
            });
        }
        let mut position = 0u8;
        Ok(core::array::from_fn(|_| {
            let index = index::<P>(position);
            position = position.saturating_add(1);
            index
        }))
    }
}

impl<'a, P: PortIndex, V> IntoIterator for &'a Ports<P, V> {
    type Item = (P, &'a V);
    type IntoIter = PortsIter<'a, P, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The ports of a [`Ports`] list in order, each with its index and what it states, as
/// [`Ports::iter`] gives them.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_units::Latency;
///
/// let declaration = Declaration::new(Latency::ZERO)
///     .audio_output(ChannelMap::MONO)
///     .audio_output(ChannelMap::STEREO)
///     .build()?;
/// let mut widths = Vec::new();
/// for (port, map) in declaration.audio_outputs() {
///     widths.push((port, map.channels().count()));
/// }
/// let [first, second] = declaration.audio_outputs().indices()?;
/// assert_eq!(widths, [(first, 1), (second, 2)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct PortsIter<'a, P, V> {
    ports: core::iter::Zip<core::slice::Iter<'a, V>, core::ops::Range<u8>>,
    kind: PhantomData<fn() -> P>,
}

impl<'a, P: PortIndex, V> Iterator for PortsIter<'a, P, V> {
    type Item = (P, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        let (value, position) = self.ports.next()?;
        Some((index::<P>(position), value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ports.size_hint()
    }
}

impl<P: PortIndex, V> ExactSizeIterator for PortsIter<'_, P, V> {}

/// A node's shape: its ports and its latency.
///
/// It is the only copy of the shape the graph reads: the [`ChannelMap`] of each audio port, the
/// count of event inputs, the capacity of each event output and the latency. Its fields are private
/// and the chain that builds it ([`Declaration::new`]) is the only way to make one. It states no
/// tail, cost, param, smoothing, subscription or wake request.
///
/// The port indices come only from a finished declaration, through [`Ports::indices`] and
/// [`Ports::iter`].
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Declaration, EventCapacity};
/// use tutti_units::Latency;
///
/// let declaration = Declaration::new(Latency::ZERO)
///     .audio_input(ChannelMap::STEREO)
///     .audio_output(ChannelMap::STEREO)
///     .event_input()
///     .event_output(EventCapacity::new(256).unwrap())
///     .build()?;
/// let [input] = declaration.audio_inputs().indices()?;
/// let [output] = declaration.audio_outputs().indices()?;
/// let [events] = declaration.event_outputs().indices()?;
/// assert_eq!(declaration.audio_inputs().get(input), Some(&ChannelMap::STEREO));
/// assert_eq!(declaration.audio_outputs().get(output), Some(&ChannelMap::STEREO));
/// assert_eq!(declaration.event_outputs().get(events).map(|c| c.get()), Some(256));
/// assert_eq!(declaration.event_inputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    latency: Latency,
    audio_inputs: Ports<AudioInput, ChannelMap>,
    audio_outputs: Ports<AudioOutput, ChannelMap>,
    event_inputs: Ports<EventInput, ()>,
    event_outputs: Ports<EventOutput, EventCapacity>,
}

impl Declaration {
    /// Starts the chain that builds a declaration of a node with processing latency `latency`.
    ///
    /// Latency is processing delay only: a musical delay is not latency.
    #[expect(
        clippy::new_ret_no_self,
        reason = "the declaration is built by a chain that starts here, and only `build` makes one"
    )]
    pub fn new(latency: Latency) -> DeclarationBuilder {
        DeclarationBuilder {
            latency,
            audio_inputs: Ports::new(),
            audio_outputs: Ports::new(),
            event_inputs: Ports::new(),
            event_outputs: Ports::new(),
            asked: [0; 4],
        }
    }

    /// The node's processing latency.
    #[must_use]
    pub const fn latency(&self) -> Latency {
        self.latency
    }

    /// The audio input ports and the channel map of each.
    #[must_use]
    pub const fn audio_inputs(&self) -> &Ports<AudioInput, ChannelMap> {
        &self.audio_inputs
    }

    /// The audio output ports and the channel map of each.
    #[must_use]
    pub const fn audio_outputs(&self) -> &Ports<AudioOutput, ChannelMap> {
        &self.audio_outputs
    }

    /// The event input ports. A port states nothing: its value is `()`.
    #[must_use]
    pub const fn event_inputs(&self) -> &Ports<EventInput, ()> {
        &self.event_inputs
    }

    /// The event output ports and the capacity of each.
    #[must_use]
    pub const fn event_outputs(&self) -> &Ports<EventOutput, EventCapacity> {
        &self.event_outputs
    }
}

/// The chain that builds a [`Declaration`]: one call per port, then [`build`](Self::build).
///
/// A port past [`MAX_PORTS`] of its kind is counted and not kept; `build` is where it is refused.
#[derive(Clone, Debug)]
#[must_use = "a declaration builder does nothing until `build` is called"]
pub struct DeclarationBuilder {
    latency: Latency,
    audio_inputs: Ports<AudioInput, ChannelMap>,
    audio_outputs: Ports<AudioOutput, ChannelMap>,
    event_inputs: Ports<EventInput, ()>,
    event_outputs: Ports<EventOutput, EventCapacity>,
    /// How many ports of each kind the chain asked for, in the order of [`PortKind`].
    asked: [usize; 4],
}

impl DeclarationBuilder {
    /// Adds an audio input port of `map`.
    pub fn audio_input(mut self, map: ChannelMap) -> Self {
        self.asked[0] = self.asked[0].saturating_add(1);
        let _ = self.audio_inputs.values.try_push(map);
        self
    }

    /// Adds an audio output port of `map`.
    pub fn audio_output(mut self, map: ChannelMap) -> Self {
        self.asked[1] = self.asked[1].saturating_add(1);
        let _ = self.audio_outputs.values.try_push(map);
        self
    }

    /// Adds an event input port.
    pub fn event_input(mut self) -> Self {
        self.asked[2] = self.asked[2].saturating_add(1);
        let _ = self.event_inputs.values.try_push(());
        self
    }

    /// Adds an event output port that holds at most `capacity` events in one block.
    pub fn event_output(mut self, capacity: EventCapacity) -> Self {
        self.asked[3] = self.asked[3].saturating_add(1);
        let _ = self.event_outputs.values.try_push(capacity);
        self
    }

    /// Finishes the declaration.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the chain asked for more than [`MAX_PORTS`] ports of one kind. The kind
    /// named is the first in the order audio input, audio output, event input, event output.
    pub fn build(self) -> Result<Declaration, TooManyPorts> {
        const KINDS: [PortKind; 4] = [
            PortKind::AudioInput,
            PortKind::AudioOutput,
            PortKind::EventInput,
            PortKind::EventOutput,
        ];
        if let Some((&kind, &count)) = KINDS
            .iter()
            .zip(&self.asked)
            .find(|&(_, &count)| count > MAX_PORTS)
        {
            return Err(TooManyPorts { kind, count });
        }
        Ok(Declaration {
            latency: self.latency,
            audio_inputs: self.audio_inputs,
            audio_outputs: self.audio_outputs,
            event_inputs: self.event_inputs,
            event_outputs: self.event_outputs,
        })
    }
}
