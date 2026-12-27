//! A node's list of ports and its latency: the [`Declaration`] and what it is made of.

use crate::continuity::Continuity;
use crate::port::{
    AudioInPlace, AudioInput, AudioOutput, AudioSink, AudioSource, EventInPlace, EventInput,
    EventOutput, EventSink, EventSource, PortIndex, index,
};
use crate::rate::{FixedRate, OutputRate, Rate};
use core::marker::PhantomData;
use tutti_buffers::ChannelMap;
use tutti_units::Latency;

/// The most ports of one kind a node may have: 64.
///
/// [`Declaration::check`] refuses a node with more.
pub const MAX_PORTS_PER_KIND: usize = 64;

/// The six kinds of port: input, output and in-place, each for audio or for events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PortKind {
    /// An audio input.
    AudioInput,
    /// An audio output.
    AudioOutput,
    /// An in-place audio port: one buffer that is both input and output.
    AudioInPlace,
    /// An event input.
    EventInput,
    /// An event output.
    EventOutput,
    /// An in-place event port: one list of events that is both input and output.
    EventInPlace,
}

impl PortKind {
    /// Every kind, in the order a declaration checks them.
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
/// [`Declaration::check`] returns it inside a [`DeclarationError`]. The `push` methods of
/// [`PortViews`](crate::PortViews) return it too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("{count} {port_kind} ports asked for, at most {MAX_PORTS_PER_KIND} fit")]
pub struct TooManyPorts {
    /// The kind of port that went past the limit.
    pub port_kind: PortKind,
    /// How many ports of that kind were asked for.
    pub count: usize,
}

/// [`Ports::indices`] was asked for a number of ports the list does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("the node has {found} ports of this kind, {expected} asked for")]
pub struct WrongPortCount {
    /// The number asked for.
    pub expected: usize,
    /// The number the list has.
    pub found: usize,
}

/// A node's ports of one kind, in the order they were added.
///
/// `P` is the kind's index type, such as [`AudioInput`]. `V` is what is said about each port:
///
/// - a [`ChannelMap`] (mono, stereo and so on) for an audio port;
/// - an [`OutputRate`] for an event output;
/// - a [`FixedRate`], the events it may add, for an in-place event port;
/// - `()` for an event input.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
///
/// let mut declaration = Declaration::new();
/// let dry = declaration.audio_input(ChannelMap::MONO);
/// let wet = declaration.audio_input(ChannelMap::STEREO);
/// assert_eq!(declaration.audio_inputs().indices()?, [dry, wet]);
/// assert_eq!(declaration.audio_inputs().get(wet), Some(&ChannelMap::STEREO));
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

    /// Returns the number of ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns whether there is no port.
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

    /// Returns what was said about the port, or `None` if the list has no port with that index.
    ///
    /// See [`Ports`] for an example.
    #[must_use]
    pub fn get(&self, port: P) -> Option<&V> {
        self.values.get(port.position())
    }

    /// Returns every port in order, each with what was said about it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    ///
    /// let mut declaration = Declaration::new();
    /// let first = declaration.audio_output(ChannelMap::MONO);
    /// let second = declaration.audio_output(ChannelMap::STEREO);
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

    /// Returns the indices of all the ports, when there are exactly `N` of them.
    ///
    /// It is how code outside a node, such as a test or the code that wires it, gets the indices.
    ///
    /// # Errors
    ///
    /// Returns [`WrongPortCount`] if the list does not have exactly `N` ports.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    ///
    /// let mut declaration = Declaration::new();
    /// let input = declaration.audio_input(ChannelMap::MONO);
    /// let [found] = declaration.audio_inputs().indices()?;
    /// assert_eq!(found, input);
    /// assert!(declaration.audio_inputs().indices::<2>().is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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

/// The list of a node's ports, and its latency.
///
/// [`Node::prepare`](crate::Node::prepare) returns one with the processor. The graph learns the
/// shape of a node from it and from nothing else.
///
/// It is built like [`std::process::Command`]. [`new`](Self::new) makes an empty one, and each
/// call that adds a port returns the new port's index. Keep the indices in your processor.
///
/// # Main ports
///
/// The *main* port of a node is the one its signal goes through: the one a graph's
/// `connect_audio` and `connect_events` wire, with no index. A node has at most one for each
/// signal and side:
///
/// - The main audio input is the first in-place audio port, else the first audio input that is
///   not a [control input](Self::control_input).
/// - The main audio output is the first in-place audio port, else the first audio output.
/// - The main event input is the first in-place event port, else the first event input.
/// - The main event output is the first in-place event port, else the first event output.
///
/// So add the signal of a node before a side chain or any other plain port of its kind, and add
/// an input that moves a setting as a control input. A node whose only audio inputs are
/// controls, such as an oscillator, has no main audio input.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{AudioSource, Declaration, PortLabel};
///
/// let mut oscillator = Declaration::new();
/// oscillator.control_input(ChannelMap::MONO, PortLabel::new(0));
/// let out = oscillator.audio_output(ChannelMap::MONO);
/// assert_eq!(oscillator.main_audio_input(), None);
/// assert_eq!(oscillator.main_audio_output(), Some(AudioSource::Output(out)));
/// ```
///
/// # Examples
///
/// A stereo effect that also takes notes and sends events:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Declaration, FixedRate, OutputRate};
/// use tutti_units::{Latency, Samples};
///
/// let mut declaration = Declaration::new();
/// let input = declaration.audio_input(ChannelMap::STEREO);
/// declaration.audio_output(ChannelMap::STEREO);
/// declaration.event_input();
/// // At most 256 events out in any span of one largest block.
/// let events = declaration.event_output(FixedRate::new(256).unwrap());
/// declaration.set_latency(Latency::new(Samples::new(64)).unwrap());
///
/// declaration.check()?;
/// assert_eq!(declaration.audio_inputs().get(input), Some(&ChannelMap::STEREO));
/// assert_eq!(
///     declaration.event_outputs().get(events),
///     Some(&OutputRate::Fixed(FixedRate::new(256).unwrap())),
/// );
/// assert_eq!(declaration.latency().get(), Samples::new(64));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # When it is checked
///
/// Nothing refuses while you fill it in. The graph calls [`check`](Self::check) when it accepts
/// the node, so an index reaches a processor only if the check passed.
///
/// A port index is its position among the ports of its kind, and it never wraps round. A 65th
/// port of a kind gets an index too, but `check` then fails.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Declaration {
    latency: Latency,
    final_call: Option<FixedRate>,
    continuity: Option<Continuity>,
    has_adoption_call: bool,
    audio_inputs: Ports<AudioInput, ChannelMap>,
    audio_outputs: Ports<AudioOutput, ChannelMap>,
    audio_in_place: Ports<AudioInPlace, ChannelMap>,
    event_inputs: Ports<EventInput, ()>,
    event_outputs: Ports<EventOutput, OutputRate>,
    event_in_place: Ports<EventInPlace, FixedRate>,
    /// The labelled audio inputs, in the order they were added.
    labels: Vec<(AudioInput, PortLabel)>,
    /// The audio inputs that move a setting.
    controls: Vec<AudioInput>,
}

/// A number you give an audio input, so that the code wiring the node can find it.
///
/// The graph does not read it. The node and the code that wires it agree on what it means, such as
/// which parameter the input moves.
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
/// assert_eq!(CUTOFF.get(), 1);
/// assert_eq!(declaration.find_audio_input(CUTOFF), Some(cutoff));
/// assert_eq!(declaration.audio_input_label(cutoff), Some(CUTOFF));
/// assert_eq!(declaration.audio_input_label(signal), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortLabel(u64);

impl PortLabel {
    /// Creates the label `number`. See [`PortLabel`] for an example.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    /// Returns the number.
    ///
    /// See [`PortLabel`] for an example.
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
    /// Creates a declaration with no ports and no latency. See [`Declaration`] for an example.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            latency: Latency::ZERO,
            final_call: None,
            continuity: None,
            has_adoption_call: false,
            audio_inputs: Ports::new(),
            audio_outputs: Ports::new(),
            audio_in_place: Ports::new(),
            event_inputs: Ports::new(),
            event_outputs: Ports::new(),
            event_in_place: Ports::new(),
            labels: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// Sets the node's latency: how many frames late its output is. The default is zero.
    ///
    /// Count only delay caused by processing, such as looking ahead. A delay that is meant to be
    /// heard, such as an echo, is not latency.
    ///
    /// See [`Declaration`] for an example.
    pub const fn set_latency(&mut self, latency: Latency) {
        self.latency = latency;
    }

    /// Asks to be called one last time when the node is removed, or when an event wire out of it
    /// is.
    ///
    /// On removal the graph calls [`Processor::end`](crate::Processor::end). When one of its event
    /// wires is removed and the node stays, it calls
    /// [`Processor::release`](crate::Processor::release). Without this call it does neither.
    ///
    /// `releases` is how many events those calls may send into each event port, on top of the
    /// port's usual rate. That way a node that used up its rate can still end its notes. A node
    /// with no event port passes [`FixedRate::ZERO`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, FixedRate};
    ///
    /// let mut declaration = Declaration::new();
    /// declaration.event_output(FixedRate::new(16).unwrap());
    /// // Room for a note-off for each of 128 notes.
    /// declaration.set_final_call(FixedRate::new(128).unwrap());
    /// assert_eq!(declaration.final_call(), FixedRate::new(128));
    /// ```
    pub const fn set_final_call(&mut self, releases: FixedRate) {
        self.final_call = Some(releases);
    }

    /// Says that the node carries on every other node of this [`Continuity`]. See there.
    pub const fn set_continuity(&mut self, continuity: Continuity) {
        self.continuity = Some(continuity);
    }

    /// Returns what was passed to [`set_continuity`](Self::set_continuity).
    #[must_use]
    pub const fn continuity(&self) -> Option<Continuity> {
        self.continuity
    }

    /// Asks for [`Processor::adopted`](crate::Processor::adopted) each time the renderer takes a
    /// new plan that has this node.
    ///
    /// ```
    /// use tutti_graph_node::Declaration;
    ///
    /// let mut declaration = Declaration::new();
    /// declaration.set_adoption_call();
    /// assert!(declaration.has_adoption_call());
    /// ```
    pub const fn set_adoption_call(&mut self) {
        self.has_adoption_call = true;
    }

    /// Returns whether [`set_adoption_call`](Self::set_adoption_call) was called.
    #[must_use]
    pub const fn has_adoption_call(&self) -> bool {
        self.has_adoption_call
    }

    /// Adds an audio input with the channels of `map`, and returns its index.
    ///
    /// See [`Ports`] for an example.
    pub fn audio_input(&mut self, map: ChannelMap) -> AudioInput {
        self.audio_inputs.add(map)
    }

    /// Adds an audio input with a [`PortLabel`], and returns its index.
    ///
    /// Give each input its own label: [`find_audio_input`](Self::find_audio_input) finds only the
    /// first. See [`PortLabel`] for an example.
    pub fn labelled_audio_input(&mut self, map: ChannelMap, label: PortLabel) -> AudioInput {
        let port = self.audio_input(map);
        self.labels.push((port, label));
        port
    }

    /// Adds an audio input that moves a setting of the node, such as a filter's cutoff, and
    /// returns its index.
    ///
    /// It is a [labelled input](Self::labelled_audio_input) that is never the node's
    /// [main input](Self#main-ports).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{Declaration, PortLabel};
    ///
    /// const CUTOFF: PortLabel = PortLabel::new(1);
    ///
    /// let mut filter = Declaration::new();
    /// let signal = filter.audio_input(ChannelMap::STEREO);
    /// let cutoff = filter.control_input(ChannelMap::MONO, CUTOFF);
    /// assert!(filter.is_control_input(cutoff));
    /// assert!(!filter.is_control_input(signal));
    /// assert_eq!(filter.find_audio_input(CUTOFF), Some(cutoff));
    /// ```
    pub fn control_input(&mut self, map: ChannelMap, label: PortLabel) -> AudioInput {
        let port = self.labelled_audio_input(map, label);
        self.controls.push(port);
        port
    }

    /// Adds an audio output with the channels of `map`, and returns its index.
    ///
    /// See [`Declaration`] for an example.
    pub fn audio_output(&mut self, map: ChannelMap) -> AudioOutput {
        self.audio_outputs.add(map)
    }

    /// Adds an in-place audio port, and returns its index.
    ///
    /// It is one buffer. When the node is called it holds the sum of the wires into it, and what
    /// the node leaves in it is the output. A gain or a filter can use one to work without copying.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{AudioInPlace, Declaration, Io, Processor};
    ///
    /// let mut declaration = Declaration::new();
    /// let port = declaration.audio_in_place(ChannelMap::MONO);
    ///
    /// struct Halve(AudioInPlace);
    ///
    /// impl Processor<f32> for Halve {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         for sample in io.audio_in_place(self.0).plane_mut(0) {
    ///             *sample *= 0.5;
    ///         }
    ///     }
    /// }
    /// #
    /// # use tutti_graph_node::testing::NodeRig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
    /// # use tutti_units::{Frame, Samples};
    /// # let processor = Box::new(Halve(port));
    /// # let mut rig = NodeRig::new(declaration, processor, RenderConfig::default())?;
    /// # rig.audio_in_place(port).plane_mut(0).fill(1.0);
    /// # rig.run(Samples::new(4), OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
    /// # assert_eq!(rig.audio_in_place(port).plane(0)[..4], [0.5; 4]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn audio_in_place(&mut self, map: ChannelMap) -> AudioInPlace {
        self.audio_in_place.add(map)
    }

    /// Adds an event input, and returns its index.
    pub fn event_input(&mut self) -> EventInput {
        self.event_inputs.add(())
    }

    /// Adds an event output of rate `rate`, and returns its index.
    ///
    /// The *rate* is the most events sent in any span of one largest block. Pass a [`FixedRate`] if
    /// the node is where the events come from. Pass a [`RelativeRate`](crate::RelativeRate) if it
    /// passes on or multiplies the events it receives.
    ///
    /// See [`Declaration`] for an example.
    pub fn event_output(&mut self, rate: impl Into<OutputRate>) -> EventOutput {
        self.event_outputs.add(rate.into())
    }

    /// Adds an in-place event port, and returns its index.
    ///
    /// It holds the events of the wires into it, and what the node leaves in it is the output.
    /// `added` is the most events the node adds in any span of one largest block. A node that only
    /// changes or drops events passes [`FixedRate::ZERO`].
    ///
    /// See [`Declaration::event_rate`] for an example.
    pub fn event_in_place(&mut self, added: FixedRate) -> EventInPlace {
        self.event_in_place.add(added)
    }

    /// Checks the declaration, as a graph does when it accepts the node.
    ///
    /// A graph calls it for you. A node's own test may call it to see that a node is refused.
    ///
    /// # Errors
    ///
    /// - [`DeclarationError::TooManyPorts`] if a kind has more than [`MAX_PORTS_PER_KIND`] ports.
    ///   The first such kind in [`PortKind::ALL`] is named.
    /// - [`DeclarationError::UnknownRateInput`] if a relative rate names a port the node does not
    ///   have.
    /// - [`DeclarationError::RepeatedRateInput`] if a relative rate names one port twice.
    ///
    /// For the last two, the first bad rate in the order of the outputs and their terms is
    /// reported.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{Declaration, DeclarationError, MAX_PORTS_PER_KIND, PortKind};
    ///
    /// let mut declaration = Declaration::new();
    /// for _ in 0..=MAX_PORTS_PER_KIND {
    ///     declaration.audio_input(ChannelMap::MONO);
    /// }
    /// let Err(DeclarationError::TooManyPorts(error)) = declaration.check() else { panic!() };
    /// assert_eq!((error.port_kind, error.count), (PortKind::AudioInput, 65));
    /// ```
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

    /// Returns the node's latency, in frames.
    #[must_use]
    pub const fn latency(&self) -> Latency {
        self.latency
    }

    /// Returns the events the final call may send, or `None` if the node asked for none.
    ///
    /// See [`set_final_call`](Self::set_final_call).
    #[must_use]
    pub const fn final_call(&self) -> Option<FixedRate> {
        self.final_call
    }

    /// Returns the audio inputs, each with its channels.
    #[must_use]
    pub const fn audio_inputs(&self) -> &Ports<AudioInput, ChannelMap> {
        &self.audio_inputs
    }

    /// Returns the first audio input with the label `label`, or `None`.
    ///
    /// See [`PortLabel`] for an example.
    #[must_use]
    pub fn find_audio_input(&self, label: PortLabel) -> Option<AudioInput> {
        let mut labels = self.labels.iter();
        labels.find_map(|&(port, given)| (given == label).then_some(port))
    }

    /// Returns the label of an audio input, or `None` if it was added without one.
    ///
    /// See [`PortLabel`] for an example.
    #[must_use]
    pub fn audio_input_label(&self, port: AudioInput) -> Option<PortLabel> {
        let mut labels = self.labels.iter();
        labels.find_map(|&(given, label)| (given == port).then_some(label))
    }

    /// Returns whether the audio input `port` was added as a
    /// [control input](Self::control_input), which has the example.
    #[must_use]
    pub fn is_control_input(&self, port: AudioInput) -> bool {
        self.controls.contains(&port)
    }

    /// Returns the [main audio input](Self#main-ports), or `None` if the node has none.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{Declaration, PortLabel};
    /// # use tutti_graph_node::AudioSink;
    ///
    /// let mut declaration = Declaration::new();
    /// declaration.control_input(ChannelMap::MONO, PortLabel::new(0));
    /// let signal = declaration.audio_input(ChannelMap::STEREO);
    /// assert_eq!(declaration.main_audio_input(), Some(AudioSink::Input(signal)));
    /// ```
    #[must_use]
    pub fn main_audio_input(&self) -> Option<AudioSink> {
        let in_place = self.audio_in_place.iter().next();
        let in_place = in_place.map(|(port, _)| AudioSink::InPlace(port));
        in_place.or_else(|| {
            let mut inputs = self.audio_inputs.iter().map(|(port, _)| port);
            let signal = inputs.find(|&port| !self.is_control_input(port));
            signal.map(AudioSink::Input)
        })
    }

    /// Returns the [main audio output](Self#main-ports), or `None` if the node has none.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{AudioSource, Declaration};
    ///
    /// let mut declaration = Declaration::new();
    /// let tap = declaration.audio_output(ChannelMap::MONO);
    /// assert_eq!(declaration.main_audio_output(), Some(AudioSource::Output(tap)));
    /// let signal = declaration.audio_in_place(ChannelMap::MONO);
    /// assert_eq!(declaration.main_audio_output(), Some(AudioSource::InPlace(signal)));
    /// ```
    #[must_use]
    pub fn main_audio_output(&self) -> Option<AudioSource> {
        let in_place = self.audio_in_place.iter().next();
        let in_place = in_place.map(|(port, _)| AudioSource::InPlace(port));
        in_place.or_else(|| {
            let first = self.audio_outputs.iter().next();
            first.map(|(port, _)| AudioSource::Output(port))
        })
    }

    /// Returns the [main event input](Self#main-ports), or `None` if the node has none.
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, EventSink};
    ///
    /// let mut declaration = Declaration::new();
    /// assert_eq!(declaration.main_event_input(), None);
    /// let notes = declaration.event_input();
    /// assert_eq!(declaration.main_event_input(), Some(EventSink::Input(notes)));
    /// ```
    #[must_use]
    pub fn main_event_input(&self) -> Option<EventSink> {
        let in_place = self.event_in_place.iter().next();
        let in_place = in_place.map(|(port, _)| EventSink::InPlace(port));
        in_place.or_else(|| {
            let first = self.event_inputs.iter().next();
            first.map(|(port, ())| EventSink::Input(port))
        })
    }

    /// Returns the [main event output](Self#main-ports), or `None` if the node has none.
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, EventSource, FixedRate};
    ///
    /// let mut declaration = Declaration::new();
    /// let notes = declaration.event_output(FixedRate::new(16).unwrap());
    /// assert_eq!(declaration.main_event_output(), Some(EventSource::Output(notes)));
    /// ```
    #[must_use]
    pub fn main_event_output(&self) -> Option<EventSource> {
        let in_place = self.event_in_place.iter().next();
        let in_place = in_place.map(|(port, _)| EventSource::InPlace(port));
        in_place.or_else(|| {
            let first = self.event_outputs.iter().next();
            first.map(|(port, _)| EventSource::Output(port))
        })
    }

    /// Returns the audio outputs, each with its channels.
    #[must_use]
    pub const fn audio_outputs(&self) -> &Ports<AudioOutput, ChannelMap> {
        &self.audio_outputs
    }

    /// Returns the in-place audio ports, each with its channels, which are those of both its sides.
    #[must_use]
    pub const fn audio_in_places(&self) -> &Ports<AudioInPlace, ChannelMap> {
        &self.audio_in_place
    }

    /// Returns the event inputs.
    #[must_use]
    pub const fn event_inputs(&self) -> &Ports<EventInput, ()> {
        &self.event_inputs
    }

    /// Returns the event outputs, each with its rate.
    #[must_use]
    pub const fn event_outputs(&self) -> &Ports<EventOutput, OutputRate> {
        &self.event_outputs
    }

    /// Returns the in-place event ports, each with the events it may add in one largest block.
    #[must_use]
    pub const fn event_in_places(&self) -> &Ports<EventInPlace, FixedRate> {
        &self.event_in_place
    }

    /// Returns the rate of the events that leave `source`, or `None` if the node has no such port.
    ///
    /// `rate_of` says how many events can arrive at each of the node's event sinks. An event
    /// output has the rate it was added with. An in-place port passes on what arrives and adds at
    /// most what it was added with.
    ///
    /// A graph uses it to size buffers. A node rarely needs it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, EventSink, EventSource, FixedRate, Rate};
    ///
    /// let mut declaration = Declaration::new();
    /// let port = declaration.event_in_place(FixedRate::new(2).unwrap());
    /// // 10 events arrive, and the node adds at most 2.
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

/// Why [`Declaration::check`] refused a declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
pub enum DeclarationError {
    /// A kind of port has more than [`MAX_PORTS_PER_KIND`].
    #[error(transparent)]
    TooManyPorts(#[from] TooManyPorts),
    /// A relative rate names an event port the node does not have.
    #[error("the rate of {output} follows {input}, which the node does not have")]
    UnknownRateInput {
        /// The output whose rate is wrong.
        output: EventOutput,
        /// The port it names.
        input: EventSink,
    },
    /// A relative rate names one event port twice. One term with the two factors added says the
    /// same.
    #[error("the rate of {output} names {input} twice")]
    RepeatedRateInput {
        /// The output whose rate is wrong.
        output: EventOutput,
        /// The port it names twice.
        input: EventSink,
    },
}
