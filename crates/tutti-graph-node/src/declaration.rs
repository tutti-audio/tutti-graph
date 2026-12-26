//! A node's shape: its [`Declaration`] and the port lists it holds.

use crate::port::{
    AudioInPlace, AudioInput, AudioOutput, EventInPlace, EventInput, EventOutput, EventSink,
    EventSource, PortIndex, index,
};
use crate::rate::{FixedRate, OutputRate, Rate};
use core::marker::PhantomData;
use tutti_buffers::ChannelMap;
use tutti_units::Latency;

/// The most ports of one kind on one side of a node.
///
/// A [`Ports`] list holds at most this many in a declaration that passes [`Declaration::check`], so
/// a port index, a `u8`, never names one past it.
pub const MAX_PORTS_PER_KIND: usize = 64;

/// The six kinds of port: an input, an output and an in-place port, of audio and of events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PortKind {
    /// An audio input port.
    AudioInput,
    /// An audio output port.
    AudioOutput,
    /// An in-place audio port: one buffer that is the node's input and its output.
    AudioInPlace,
    /// An event input port.
    EventInput,
    /// An event output port.
    EventOutput,
    /// An in-place event port: one list of events that is the node's input and its output.
    EventInPlace,
}

impl PortKind {
    /// Every kind, in the order the declaration counts them.
    pub const ALL: [Self; 6] = [
        Self::AudioInput,
        Self::AudioOutput,
        Self::AudioInPlace,
        Self::EventInput,
        Self::EventOutput,
        Self::EventInPlace,
    ];
}

impl core::fmt::Display for PortKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::AudioInput => "audio input",
            Self::AudioOutput => "audio output",
            Self::AudioInPlace => "in-place audio",
            Self::EventInput => "event input",
            Self::EventOutput => "event output",
            Self::EventInPlace => "in-place event",
        })
    }
}

/// A node asked for more than [`MAX_PORTS_PER_KIND`] ports of one kind.
///
/// [`Declaration::check`] (inside a [`DeclarationError`]) and the `push` methods of
/// [`PortViews`](crate::PortViews) return it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("{count} {port_kind} ports asked for, at most {MAX_PORTS_PER_KIND} fit")]
pub struct TooManyPorts {
    /// The kind of port that went past the bound.
    pub port_kind: PortKind,
    /// How many ports of that kind were asked for.
    pub count: usize,
}

/// [`Ports::indices`] was asked for a count the list does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("the node has {found} ports of this kind, {expected} asked for")]
pub struct WrongPortCount {
    /// The count the caller asked for.
    pub expected: usize,
    /// The count the list holds.
    pub found: usize,
}

/// The ports of one kind on one side of a node, in the order they were added.
///
/// `P` is the kind's index type and `V` what a port of that kind states: a [`ChannelMap`] for an
/// audio port, the [`OutputRate`] for an event output, the events per window it may add
/// ([`FixedRate`]) for an in-place event port and `()` for an event input. A list holds at most
/// [`MAX_PORTS_PER_KIND`] ports.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
///
/// let mut declaration = Declaration::new();
/// let dry = declaration.audio_input(ChannelMap::MONO);
/// let wet = declaration.audio_input(ChannelMap::STEREO);
/// assert_eq!(declaration.audio_inputs().indices()?, [dry, wet]);
/// assert_eq!(declaration.audio_inputs().get(dry), Some(&ChannelMap::MONO));
/// assert_eq!(declaration.audio_inputs().get(wet), Some(&ChannelMap::STEREO));
/// assert_eq!(declaration.audio_inputs().iter().count(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ports<P, V> {
    values: Vec<V>,
    kind: PhantomData<fn() -> P>,
}

impl<P, V> Ports<P, V> {
    /// A list with no port.
    const fn new() -> Self {
        Self {
            values: Vec::new(),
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
    /// Appends a port that states `value` and returns its index, which saturates at `u8::MAX`.
    fn add(&mut self, value: V) -> P {
        let position = u8::try_from(self.values.len()).unwrap_or(u8::MAX);
        self.values.push(value);
        index::<P>(position)
    }

    /// What the port `port` states, or `None` if the list has no port at that position.
    #[must_use]
    pub fn get(&self, port: P) -> Option<&V> {
        self.values.get(port.position())
    }

    /// Every port in order, with what it states.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    ///
    /// let mut declaration = Declaration::new();
    /// let (first, second) = (declaration.audio_output(ChannelMap::MONO), declaration.audio_output(ChannelMap::STEREO));
    /// let mut widths = Vec::new();
    /// for (port, map) in declaration.audio_outputs().iter() {
    ///     widths.push((port, map.channels().count()));
    /// }
    /// assert_eq!(widths, [(first, 1), (second, 2)]);
    /// ```
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = (P, &V)> + DoubleEndedIterator + core::iter::FusedIterator + Clone
    {
        self.values
            .iter()
            .zip(0..u8::MAX)
            .map(|(value, position)| (index::<P>(position), value))
    }

    /// The indices of exactly `N` ports, in order.
    ///
    /// # Errors
    ///
    /// [`WrongPortCount`] when the list does not hold `N` ports.
    pub fn indices<const N: usize>(&self) -> Result<[P; N], WrongPortCount> {
        if self.values.len() != N {
            return Err(WrongPortCount {
                expected: N,
                found: self.values.len(),
            });
        }
        Ok(core::array::from_fn(|position| index::<P>(position as u8)))
    }
}

/// A node's shape: its ports, the rates of its event outputs and its latency.
///
/// A plain value, like [`std::process::Command`]: [`Declaration::new`] makes an empty one and a
/// call per port adds it and returns the index of the port it added. Nothing refuses while the node
/// fills it in; the graph runs [`check`](Self::check) when it accepts the node (`Graph::add`
/// of `tutti-graph`, the node rig of the `testing` module) and refuses a declaration that fails
/// with [`PrepareError::Declaration`](crate::PrepareError::Declaration), so an index reaches a
/// [`Processor`](crate::Processor) only through a declaration that passed.
///
/// It is the only copy of the shape the graph reads: the [`ChannelMap`] of each audio port, the
/// count of event inputs, the rate of each event output, the events each in-place event port may add,
/// the latency, and whether the node wants a final call when it is removed. Its fields are private.
/// It states no tail, cost, param, smoothing, subscription or wake request. An audio input can also
/// have a [`PortLabel`], which the graph does not read, but by which two declarations can differ.
///
/// The index of a port is the position among the ports of its kind. An index past the bound (the
/// 65th port of a kind) is returned too, but then `check` returns
/// [`DeclarationError::TooManyPorts`], so no [`Io`](crate::Io) exists for the index to be used with.
/// A kind's position saturates at 255, so a `u8` index never wraps. The indices of a finished
/// declaration are also read through [`Ports::indices`] and [`Ports::iter`].
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Declaration, FixedRate, OutputRate};
/// use tutti_units::{Latency, Samples};
///
/// let mut declaration = Declaration::new();
/// declaration.set_latency(Latency::new(Samples::new(64)).unwrap());
/// let input = declaration.audio_input(ChannelMap::STEREO);
/// declaration.audio_output(ChannelMap::STEREO);
/// declaration.event_input();
/// let events = declaration.event_output(FixedRate::new(256).unwrap());
/// declaration.check()?;
/// assert_eq!(declaration.audio_inputs().get(input), Some(&ChannelMap::STEREO));
/// assert_eq!(
///     declaration.event_outputs().get(events),
///     Some(&OutputRate::Fixed(FixedRate::new(256).unwrap())),
/// );
/// assert_eq!(declaration.latency().get(), Samples::new(64));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Declaration {
    latency: Latency,
    final_call: Option<FixedRate>,
    audio_inputs: Ports<AudioInput, ChannelMap>,
    audio_outputs: Ports<AudioOutput, ChannelMap>,
    audio_in_place: Ports<AudioInPlace, ChannelMap>,
    event_inputs: Ports<EventInput, ()>,
    event_outputs: Ports<EventOutput, OutputRate>,
    event_in_place: Ports<EventInPlace, FixedRate>,
    /// The labelled audio inputs, in the order they were added.
    labels: Vec<(AudioInput, PortLabel)>,
}

/// A number that a node gives one of its audio inputs, so that the code that wires the node can
/// find it ([`Declaration::labelled_audio_input`]).
///
/// The graph never reads it. What it means is agreed between the node and the code that wires it,
/// such as the parameter the input moves.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Declaration, PortLabel};
///
/// const CUTOFF: PortLabel = PortLabel::new(1);
///
/// let mut declaration = Declaration::new();
/// let signal = declaration.audio_input(ChannelMap::STEREO);
/// let cutoff = declaration.labelled_audio_input(ChannelMap::MONO, CUTOFF);
/// assert_eq!(declaration.find_audio_input(CUTOFF), Some(cutoff));
/// assert_eq!(declaration.audio_input_label(cutoff), Some(CUTOFF));
/// assert_eq!(declaration.audio_input_label(signal), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortLabel(u64);

impl PortLabel {
    /// Creates the label `number`.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl Default for Declaration {
    fn default() -> Self {
        Self::new()
    }
}

impl Declaration {
    /// A declaration with no ports and no latency.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            latency: Latency::ZERO,
            final_call: None,
            audio_inputs: Ports::new(),
            audio_outputs: Ports::new(),
            audio_in_place: Ports::new(),
            event_inputs: Ports::new(),
            event_outputs: Ports::new(),
            event_in_place: Ports::new(),
            labels: Vec::new(),
        }
    }

    /// Sets the node's processing latency: how many frames later than its input its output comes
    /// out. The default is none.
    ///
    /// Latency is processing delay only: a musical delay is not latency.
    pub const fn set_latency(&mut self, latency: Latency) {
        self.latency = latency;
    }

    /// Asks for a final call: when the node is removed, the renderer calls
    /// [`Processor::end`](crate::Processor::end) once, in a last block of the plan that still has the
    /// node; and when an event wire out of one of its event outputs is removed while the node stays,
    /// it calls [`Processor::release`](crate::Processor::release) in a last block of the plan that
    /// still has the wire. The default is neither.
    ///
    /// `releases` is the most events `end` pushes into each event output and in-place event port, and
    /// `release` into each event output, on top of the port's rate, so that a node that has used its whole rate can still release what it
    /// started. The graph sizes every value, line and downstream rate for the port's rate plus
    /// `releases`; [`process`](crate::Processor::process) is still kept to the rate alone. A node
    /// with no event port passes [`FixedRate::ZERO`].
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, FixedRate};
    ///
    /// let mut declaration = Declaration::new();
    /// declaration.event_output(FixedRate::new(16).unwrap());
    /// declaration.set_final_call(FixedRate::new(128).unwrap());
    /// assert_eq!(declaration.final_call(), FixedRate::new(128));
    /// ```
    pub const fn set_final_call(&mut self, releases: FixedRate) {
        self.final_call = Some(releases);
    }

    /// Adds an audio input port of `map` and returns its index.
    pub fn audio_input(&mut self, map: ChannelMap) -> AudioInput {
        self.audio_inputs.add(map)
    }

    /// Adds an audio input port of `map` with the label `label`, and returns its index.
    ///
    /// Give each input a label of its own: [`find_audio_input`](Self::find_audio_input)
    /// finds the first.
    pub fn labelled_audio_input(&mut self, map: ChannelMap, label: PortLabel) -> AudioInput {
        let port = self.audio_input(map);
        self.labels.push((port, label));
        port
    }

    /// Adds an audio output port of `map` and returns its index.
    pub fn audio_output(&mut self, map: ChannelMap) -> AudioOutput {
        self.audio_outputs.add(map)
    }

    /// Adds an in-place audio port of `map` and returns its index: one buffer that holds the sum
    /// of its wires when the node is called and the node's output after it.
    pub fn audio_in_place(&mut self, map: ChannelMap) -> AudioInPlace {
        self.audio_in_place.add(map)
    }

    /// Adds an event input port and returns its index.
    pub fn event_input(&mut self) -> EventInput {
        self.event_inputs.add(())
    }

    /// Adds an event output port of rate `rate` and returns its index: a [`FixedRate`] for a true
    /// source, or a [`RelativeRate`](crate::RelativeRate) that follows the node's event inputs.
    pub fn event_output(&mut self, rate: impl Into<OutputRate>) -> EventOutput {
        self.event_outputs.add(rate.into())
    }

    /// Adds an in-place event port and returns its index. It may add at most `added` events in any
    /// window of `max_block` frames to the events that arrive at it. A port that only edits or
    /// drops events adds [`FixedRate::ZERO`].
    pub fn event_in_place(&mut self, added: FixedRate) -> EventInPlace {
        self.event_in_place.add(added)
    }

    /// Checks the declaration, as the graph does when it accepts the node.
    ///
    /// It is public so the graph crate and the node rig, which accept declarations from nodes, run
    /// the one check; a node's own test may call it to see the refusal.
    ///
    /// # Errors
    ///
    /// - [`DeclarationError::TooManyPorts`] when a kind has more than [`MAX_PORTS_PER_KIND`]
    ///   ports; the kind named is the first in the order of [`PortKind::ALL`].
    /// - [`DeclarationError::UnknownRateInput`] and [`DeclarationError::RepeatedRateInput`] for the
    ///   first relative rate, in the order of the outputs and of their terms, that names a port the
    ///   node does not have, or one port twice.
    pub fn check(&self) -> Result<(), DeclarationError> {
        let counts = [
            self.audio_inputs.len(),
            self.audio_outputs.len(),
            self.audio_in_place.len(),
            self.event_inputs.len(),
            self.event_outputs.len(),
            self.event_in_place.len(),
        ];
        let past = PortKind::ALL
            .into_iter()
            .zip(counts)
            .find(|&(_, count)| count > MAX_PORTS_PER_KIND);
        if let Some((port_kind, count)) = past {
            return Err(TooManyPorts { port_kind, count }.into());
        }
        self.rate_error().map_or(Ok(()), Err)
    }

    /// The node's processing latency.
    #[must_use]
    pub const fn latency(&self) -> Latency {
        self.latency
    }

    /// The releases of the node's final call ([`set_final_call`](Self::set_final_call)), or `None`
    /// for a node that asks for no final call.
    #[must_use]
    pub const fn final_call(&self) -> Option<FixedRate> {
        self.final_call
    }

    /// The audio input ports and the channel map of each.
    #[must_use]
    pub const fn audio_inputs(&self) -> &Ports<AudioInput, ChannelMap> {
        &self.audio_inputs
    }

    /// The first audio input with the label `label`, or `None` if no input has it.
    #[must_use]
    pub fn find_audio_input(&self, label: PortLabel) -> Option<AudioInput> {
        let mut labels = self.labels.iter();
        labels.find_map(|&(port, given)| (given == label).then_some(port))
    }

    /// The label of the audio input `port`, or `None` if it was added without one.
    #[must_use]
    pub fn audio_input_label(&self, port: AudioInput) -> Option<PortLabel> {
        let mut labels = self.labels.iter();
        labels.find_map(|&(given, label)| (given == port).then_some(label))
    }

    /// The audio output ports and the channel map of each.
    #[must_use]
    pub const fn audio_outputs(&self) -> &Ports<AudioOutput, ChannelMap> {
        &self.audio_outputs
    }

    /// The in-place audio ports and the channel map of each, which is the map of both its sides.
    #[must_use]
    pub const fn audio_in_places(&self) -> &Ports<AudioInPlace, ChannelMap> {
        &self.audio_in_place
    }

    /// The event input ports. A port states nothing: its value is `()`.
    #[must_use]
    pub const fn event_inputs(&self) -> &Ports<EventInput, ()> {
        &self.event_inputs
    }

    /// The event output ports and the rate each states.
    #[must_use]
    pub const fn event_outputs(&self) -> &Ports<EventOutput, OutputRate> {
        &self.event_outputs
    }

    /// The in-place event ports and the events each may add in any window of `max_block` frames.
    #[must_use]
    pub const fn event_in_places(&self) -> &Ports<EventInPlace, FixedRate> {
        &self.event_in_place
    }

    /// The rate of the events that leave `source` when the events at each of the node's sinks
    /// arrive at `rate_of(sink)`, or `None` if the node has no such port.
    ///
    /// An event output has the rate it states. An in-place event port passes on what arrives at it
    /// and adds at most what it states: its rate is `added + 1 × rate_of(the port)`.
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, EventSink, EventSource, FixedRate, Rate};
    ///
    /// let mut declaration = Declaration::new();
    /// let port = declaration.event_in_place(FixedRate::new(2).unwrap());
    /// let rate = declaration.event_rate(EventSource::InPlace(port), |sink| {
    ///     assert_eq!(sink, EventSink::InPlace(port));
    ///     Rate::new(10)
    /// });
    /// assert_eq!(rate, Some(Rate::new(12)));
    /// ```
    #[must_use]
    pub fn event_rate(
        &self,
        source: EventSource,
        mut rate_of: impl FnMut(EventSink) -> Rate,
    ) -> Option<Rate> {
        match source {
            EventSource::Output(port) => {
                self.event_outputs.get(port).map(|rate| rate.apply(rate_of))
            }
            EventSource::InPlace(port) => self
                .event_in_place
                .get(port)
                .map(|&added| Rate::from(added).saturating_add(rate_of(EventSink::InPlace(port)))),
        }
    }

    /// Whether the node has the event port `sink`.
    fn has_sink(&self, sink: EventSink) -> bool {
        match sink {
            EventSink::Input(port) => self.event_inputs.get(port).is_some(),
            EventSink::InPlace(port) => self.event_in_place.get(port).is_some(),
        }
    }

    /// The first relative rate that names a port the node lacks, or one port twice.
    fn rate_error(&self) -> Option<DeclarationError> {
        self.event_outputs.iter().find_map(|(output, rate)| {
            let OutputRate::Relative(rate) = rate else {
                return None;
            };
            rate.terms().enumerate().find_map(|(at, (input, _))| {
                if !self.has_sink(input) {
                    Some(DeclarationError::UnknownRateInput { output, input })
                } else if rate.terms().take(at).any(|(earlier, _)| earlier == input) {
                    Some(DeclarationError::RepeatedRateInput { output, input })
                } else {
                    None
                }
            })
        })
    }
}

/// [`Declaration::check`] refused the declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
pub enum DeclarationError {
    /// The declaration has more than [`MAX_PORTS_PER_KIND`] ports of one kind.
    #[error(transparent)]
    TooManyPorts(#[from] TooManyPorts),
    /// A relative rate names an event port the node does not have.
    #[error("the rate of {output} follows {input}, which the node does not have")]
    UnknownRateInput {
        /// The output whose rate names the port.
        output: EventOutput,
        /// The port it names.
        input: EventSink,
    },
    /// A relative rate names one event port in two terms. One term with the sum of the factors
    /// states the same rate.
    #[error("the rate of {output} names {input} twice")]
    RepeatedRateInput {
        /// The output whose rate names the port twice.
        output: EventOutput,
        /// The port it names twice.
        input: EventSink,
    },
}
