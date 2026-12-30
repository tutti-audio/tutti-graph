//! The song's transport as your program changes it and the synced nodes read it.

use core::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use arc_lend::Publisher;
use tutti_graph_node::tutti_rt_notify::{Notifier, NotifierList};
use tutti_graph_node::{Commit, MAX_BLOCKS_BEFORE_COMMIT_STARTS, RunningReader};
use tutti_rt_lock::Mutex;
use tutti_timeline::{
    Command, CommandError, CommandId, FinishedCommand, LocateId, Machine, Position, Transport,
    WaitingCommand,
};
use tutti_units::{Frame, Samples};

use crate::TransportSource;
use crate::graphs::Graphs;
use crate::transport_source::{TransportOrigin, last_locate_id};

/// How long the past is kept unless [`Machine::set_history_length`] says otherwise, in seconds:
/// longer than any sound card is behind.
const DEFAULT_HISTORY_SECONDS: usize = 60;

/// Plays, stops and moves through a song, and hands every change to the nodes that follow it.
///
/// A *transport* is the play head of a song. This is a [`Machine`], which works out the frame each
/// command takes effect on, joined to the nodes that read the result. Make one, give each node `&`
/// of it, and then only send it commands. [`source`](Self::source) is what such a node takes, for
/// code that needs it as a value. Inside a plugin, whose host moves the song, use
/// [`HostTransportWriter`](crate::HostTransportWriter) instead.
///
/// It has no thread and no clock: you say which frame it is.
///
/// # Examples
///
/// A node reads a Play with no other call:
///
/// ```
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_graph_transport::{SyncedTransport, TransportPublisher};
/// use tutti_rt_metrics::shared_counter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{At, Command, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// let mut transport = TransportPublisher::new(start);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In the node's `prepare`.
/// let (counter, _losses) = shared_counter();
/// let mut node = SyncedTransport::new(&transport, counter, &mut cx)?;
///
/// // In your program: play from frame 0, of which no node has computed any yet.
/// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
///
/// // In the node's `process`: half a second on, at 120 beats a minute, is beat 1.
/// node.read(Frame::ZERO..Frame::new(512), |song| {
///     let position = song.unwrap().at(Frame::new(24_000)).position_at(Frame::new(24_000));
///     assert_eq!(position.beat, Beat::new(1.0));
/// });
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # While frames are rendered
///
/// Call [`advance`](Self::advance) with the frames rendered so far, now and then. It tells which
/// commands ended. The nodes change on the right frame also if you call it late.
///
/// # Latency
///
/// A node with latency after it computes frames before they are heard. Commit each change of the
/// graph through [`change_latency`](Self::change_latency). A command given afterwards through
/// [`command`](Self::command) then takes effect late enough for every node, also for those of a
/// graph that the renderer has yet to take. A longer latency moves waiting ones too, as
/// `change_latency` says.
///
/// For a graph, make the publisher with [`with_graph`](Self::with_graph), so that it knows which
/// graph runs and a lower latency counts from then on.
///
/// # Where the song is
///
/// [`position_at`](Self::position_at) answers for a frame that is being heard now, which may be
/// long after it was rendered: the last 60 seconds are kept.
pub struct TransportPublisher {
    machine: Machine,
    /// Holds what `machine.transport()` returned at the last change.
    publisher: Publisher<Transport>,
    /// The graphs that may run, as of the last commit.
    graphs: Graphs,
    /// Says which graph runs. `None` for a publisher made with [`new`](Self::new).
    running: Option<RunningReader>,
    /// The longest latency of all that was committed, which counts without `running`.
    longest_latency: Samples,
    notifiers: NotifierList,
    /// As in [`TransportOrigin::Published`].
    last_locate_id: Arc<Mutex<LocateId>>,
}

impl TransportPublisher {
    /// Creates a publisher that starts at `transport`, with no latency and nothing queued, for a
    /// program whose graph has no latency to lower.
    ///
    /// Nothing tells it which graph runs, so the [latency](Self::latency) is the longest ever
    /// committed. With a graph, use [`with_graph`](Self::with_graph).
    ///
    /// Changes queued in `transport` are dropped, as by [`Machine::new`]. The last 60 seconds of
    /// what played are kept, for [`position_at`](Self::position_at); change that with
    /// [`update`](Self::update) and [`Machine::set_history_length`].
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn new(transport: Transport) -> Self {
        let history = transport.sample_rate().get() as usize * DEFAULT_HISTORY_SECONDS;
        let mut machine = Machine::new(transport);
        machine.set_history_length(Samples::new(history));
        let publisher = Publisher::new(machine.transport().clone());
        let last_locate_id = Arc::new(Mutex::new(last_locate_id(machine.transport())));
        Self {
            machine,
            publisher,
            graphs: Graphs::default(),
            running: None,
            longest_latency: Samples::ZERO,
            notifiers: NotifierList::default(),
            last_locate_id,
        }
    }

    /// Creates a publisher as [`new`](Self::new) does, for the graph whose running ticket
    /// `running` reads.
    ///
    /// Give it the reader before the first commit, and then commit every change of that graph
    /// through [`change_latency`](Self::change_latency). One publisher follows one graph.
    ///
    /// # Examples
    ///
    /// A lower latency counts once the renderer runs its graph:
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::Transport;
    /// use tutti_units::{Frame, Samples};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// let mut transport = TransportPublisher::with_graph(start, graph.running_reader());
    /// let metrics = graph.metrics().clone();
    /// let reachable = || Frame::new(metrics.frames_rendered());
    ///
    /// // As if these two graphs had 600 frames of latency and none.
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    /// transport.change_latency(Samples::new(600), reachable, || graph.commit())?;
    /// renderer.render(block, |_, _, _| {});
    ///
    /// graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// transport.change_latency(Samples::ZERO, reachable, || graph.commit())?;
    /// assert_eq!(transport.latency(), Samples::new(600));
    ///
    /// renderer.render(block, |_, _, _| {});
    /// assert_eq!(transport.latency(), Samples::ZERO);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_graph(transport: Transport, running: RunningReader) -> Self {
        Self {
            running: Some(running),
            ..Self::new(transport)
        }
    }

    /// Returns what a node takes that follows this transport.
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(TransportOrigin::Published {
            publisher: self.publisher.clone(),
            notifiers: self.notifiers.clone(),
            last_locate_id: Some(Arc::clone(&self.last_locate_id)),
        })
    }

    /// Has `notifier` notified after each change of the song that your program makes.
    ///
    /// A node that reads the transport through a
    /// [`SyncedTransport`](crate::SyncedTransport) needs no call: its background work is told. Use
    /// this for work of your own. A notifier is forgotten once it is
    /// [closed](Notifier::is_closed).
    ///
    /// # Examples
    ///
    /// Work added to a queue by hand, such as reading what the song needs next:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::Transport;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// transport.add_change_notifier(notifier);
    /// ```
    pub fn add_change_notifier(&mut self, notifier: Notifier) {
        self.notifiers.add(notifier);
    }

    /// Queues `command` and returns its number.
    ///
    /// `reachable` is the first frame that no node has rendered or is rendering, not counting
    /// latency: the [latency](Self::latency) is added here. The command takes effect on the frame
    /// its [`At`](tutti_timeline::At) names, and no earlier than that sum.
    ///
    /// Nor does it take effect before the earliest frame that a command given earlier could, so
    /// commands for the next block take effect in the order given, whatever the latency and
    /// `reachable` did in between.
    ///
    /// After a [`change_latency`](Self::change_latency), a command also takes effect no earlier
    /// than the latency after the frame from which the new graph is sure to compute, so that a
    /// node new in that graph misses nothing of the song. That frame is three of the largest blocks
    /// after the one `reachable` returned after the commit, and a commit that lowered the latency
    /// counts the longer one here. So right after a commit
    /// [`At::NextBlock`](tutti_timeline::At::NextBlock) is up to three blocks later than it would
    /// be. A bar or grid line before that earliest frame is passed over for the next one. A
    /// frame before it, or a beat that the song reaches before it, is too early: the command takes
    /// effect as soon as it can and counts as late, or, for a beat in a loop, when the loop comes
    /// round to it again.
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// # Errors
    ///
    /// Returns a [`CommandError`] if the command can never take effect, or if
    /// [`Machine::CAPACITY`] commands wait. See [`Machine::command`].
    ///
    /// # Examples
    ///
    /// A play cannot be timed at a beat, which a stopped transport never reaches:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, CommandError, Transport};
    /// use tutti_units::{Beat, Frame};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = Command::Play { at: At::Beat(Beat::new(4.0)) };
    /// let refused = transport.command(play, Frame::ZERO);
    /// assert!(matches!(refused, Err(CommandError::PlayAtBeat(_))));
    /// ```
    pub fn command(
        &mut self,
        command: Command,
        reachable: Frame,
    ) -> Result<CommandId, CommandError> {
        let from = reachable + self.latency();
        let id = self.machine.command(command, from)?.id;
        self.publish_if_changed();
        Ok(id)
    }

    /// Returns the first frame on which a command given now takes effect: the frame of a
    /// [command](Self::command) for [`At::NextBlock`](tutti_timeline::At::NextBlock) given with
    /// the same `reachable`. A command for any other [`At`](tutti_timeline::At) takes effect no
    /// earlier.
    ///
    /// Use it to read the song as a command given now would find it, such as the tempo after the
    /// commands that wait for that frame.
    ///
    /// Before the first block, give [`Frame::ZERO`], as `command` does then. With a transport that
    /// starts stopped the answer is the [latency](Self::latency), unless a command or a commit
    /// before has a later frame, and a commit made then adds no blocks. One exception: made
    /// [`with_graph`](Self::with_graph), a first commit that has nothing to send counts as a graph
    /// that runs, and adds three blocks. While nothing renders, such as without a sound card,
    /// `reachable` stands still and so does the answer, until the next
    /// [commit](Self::change_latency).
    ///
    /// A later call returns an earlier frame in one case, given a `reachable` that does not go
    /// back: the renderer has taken a graph of lower latency since, and nothing given or committed
    /// keeps the frame where it was. The nodes that stay in that graph are asked again for the
    /// frames they had computed further ahead, so they follow a command given on one of them, and
    /// commands keep their order all the same. A command that waits can also be moved later, by a
    /// commit of a longer latency.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let slow = TempoMap::constant(Bpm::new(60.0).unwrap());
    /// let command = Command::Tempo { map: slow.clone(), at: At::NextBlock };
    /// transport.command(command, Frame::new(1_024))?;
    ///
    /// // The tempo given is in the song at the frame a command given now would reach.
    /// let frame = transport.earliest_command_frame(Frame::new(1_024));
    /// assert_eq!(*transport.machine().transport().at(frame).tempo_map(), slow);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn earliest_command_frame(&self, reachable: Frame) -> Frame {
        self.machine.earliest_frame(reachable + self.latency())
    }

    /// Returns the frame the waiting command with the number `id` takes effect on as things are.
    ///
    /// It is the frame that [`finished`](Self::finished) will report, if nothing more is given or
    /// cancelled. [`change_latency`](Self::change_latency) with a longer latency can move it, and
    /// so can the commands given later, so ask again after them. A command timed at a beat, bar or
    /// grid line also moves with the tempo, the meter, the loop and the position of the song.
    ///
    /// Returns `None` if the command was applied or cancelled, if `id` is the number of no waiting
    /// command, if a waiting stop is going to cancel it, or if nothing that waits brings it to a
    /// frame, as for one at a beat in a stopped song. It is [`Machine::command_frame`].
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// use tutti_graph_node::Commit;
    /// use tutti_graph_node::tutti_rt_seqlock::Generation;
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::{Frame, Samples};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let id = transport.command(Command::Play { at: At::NextBlock }, Frame::new(1_024))?;
    /// assert_eq!(transport.command_frame(id), Some(Frame::new(1_024)));
    ///
    /// // A commit of a graph with 256 frames of latency moves the command: three blocks may
    /// // pass before the graph is taken, and it then computes 256 frames ahead.
    /// let rendered = || Frame::new(1_024);
    /// // `commit` stands for `graph.commit()`.
    /// let commit = || Ok::<_, ()>(Commit::new(Generation::new(1), None));
    /// transport.change_latency(Samples::new(256), rendered, commit).unwrap();
    /// assert_eq!(transport.command_frame(id), Some(Frame::new(2_816)));
    ///
    /// // Frame 2 816 has been rendered.
    /// transport.advance(Frame::new(2_817));
    /// assert_eq!(transport.command_frame(id), None);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn command_frame(&self, id: CommandId) -> Option<Frame> {
        self.machine.command_frame(id)
    }

    /// Returns whether [`command`](Self::command) would accept `command` now, if the queue has
    /// room for it.
    ///
    /// A full queue is not reported. It is full when [`pending`](Self::pending) equals
    /// [`Machine::CAPACITY`].
    ///
    /// # Errors
    ///
    /// As [`Machine::check`].
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// assert!(transport.check(&Command::Play { at: At::NextBar }).is_ok());
    /// ```
    pub fn check(&self, command: &Command) -> Result<(), CommandError> {
        self.machine.check(command)
    }

    /// Cancels the waiting commands that `predicate` returns `true` for, gives them back and
    /// hands the change to the nodes.
    ///
    /// `reachable` is as for [`command`](Self::command): the [latency](Self::latency) is added
    /// here. A command that takes effect before that sum is past cancelling. A cancelled command is
    /// never in [`finished`](Self::finished). See [`Machine::cancel_if`].
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// Take back a Play that waits for the next bar:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = transport.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
    ///
    /// let cancelled = transport.cancel_if(Frame::new(1_000), |id, _| id == play);
    /// assert_eq!(cancelled.len(), 1);
    /// assert_eq!(transport.pending(), 0);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use = "the cancelled commands are lost"]
    pub fn cancel_if(
        &mut self,
        reachable: Frame,
        predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Vec<WaitingCommand> {
        let from = reachable + self.latency();
        let commands = self.machine.cancel_if(from, predicate).commands;
        self.publish_if_changed();
        commands
    }

    /// Returns the latency added to the frame of each command.
    ///
    /// It is the longest latency of the graphs that may run: the one the renderer runs, one it is
    /// taking, the one committed last, and one that a commit which panicked may have sent. So a
    /// longer latency counts from its commit, and a lower one once the renderer runs its graph, or
    /// at once if its commit replaces the only longer one, which then never runs.
    ///
    /// A publisher made with [`new`](Self::new) cannot tell which graph runs, and returns the
    /// longest latency ever committed.
    ///
    /// See [`with_graph`](Self::with_graph) and [`change_latency`](Self::change_latency) for
    /// examples.
    #[must_use]
    pub fn latency(&self) -> Samples {
        match self.running {
            Some(_) => self.graphs().latency(),
            None => self.longest_latency,
        }
    }

    /// Commits a change of the graph whose latency is `latency` afterwards.
    ///
    /// Commit every change of the graph through this call. A node with latency after it computes
    /// frames before they are heard, so each command must take effect that much later. `commit`
    /// sends the change to the renderer and returns what it sent, and `reachable` returns the
    /// first frame that no node has rendered or is rendering.
    ///
    /// `reachable` is a function because the publisher cannot count the renderer's frames itself,
    /// and needs the frame at two moments: before `commit`, to move the commands, and after it,
    /// to know which blocks may still be the old graph's. A frame you read beforehand could be
    /// stale by then, so read the renderer's count inside it.
    ///
    /// `latency` is that of the graph as edited, before the commit: with `tutti-graph`,
    /// `graph.topology().timing().alignment()`. `Graph::output_latency` still says that of the
    /// last commit.
    ///
    /// The renderer may render its first block of the new graph up to three blocks
    /// ([`MAX_BLOCKS_BEFORE_COMMIT_STARTS`]) after the frame `reachable` returns after `commit`. At
    /// worst it is then just taking the graph committed before, and still has to render:
    ///
    /// 1. a last block of the graph it had, if the one it is taking removes a node with a last
    ///    call, or a wire whose events have to be released;
    /// 2. the first block of the graph it is taking;
    /// 3. a last block of that graph, if the new one removes such a node or wire.
    ///
    /// The publisher takes the block to be the [largest](Transport::max_block) of its transport,
    /// so give the transport the largest block of the renderer. A command given after the commit
    /// waits for those blocks too; see [`command`](Self::command).
    ///
    /// No block is added when `reachable` returns 0 after `commit` and no graph is seen to run:
    /// before the first block there is no graph before the new one. A renderer's count of the
    /// frames it has rendered, such as `frames_rendered()`, stays 0 until its first block ends,
    /// but a publisher made [`with_graph`](Self::with_graph) sees the graph of that block run.
    /// One made with [`new`](Self::new) does not, so a commit during the first block adds no
    /// block, and a node new in that graph may then miss the start of a song.
    ///
    /// When the new latency is longer than that of the graph committed last, every command that no
    /// node can have computed yet is kept from the nodes while `commit` runs, and then takes
    /// effect no earlier than the frame `reachable` returns after it, plus those three blocks,
    /// plus the [latency](Self::latency) then. So a song does not start with its first beat
    /// missing, however long `commit` takes. A command that a node may have computed, one before
    /// the frame `reachable` returned before `commit` plus the latency then, stays where it is,
    /// whether or not [`advance`](Self::advance) has passed it.
    ///
    /// # Errors
    ///
    /// Returns what `commit` returns. The latency then stays as it was, and so do the commands
    /// that wait, except one whose frame was rendered while `commit` ran: it takes effect as
    /// soon as it can.
    ///
    /// # Panics
    ///
    /// If `commit` panics, the commands kept from the nodes are given back to them and the panic
    /// goes on. The graph may or may not have changed by then, so the new latency counts as
    /// well, until a graph committed later runs (for good with [`new`](Self::new)), and commands
    /// wait for the new graph as after a commit that succeeded.
    ///
    /// If `reachable` panics after `commit` has returned, the latency of a change that was made
    /// is counted all the same, but the commands kept from the nodes go back to the frames they
    /// had, which may now be too early for them, and later commands do not wait for the new
    /// graph.
    ///
    /// # Examples
    ///
    /// A play that waits is moved behind the latency of the new graph:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// use std::convert::Infallible;
    /// use tutti_graph_node::Commit;
    /// use tutti_graph_node::tutti_rt_seqlock::Generation;
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::{Frame, Samples};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    ///
    /// // `commit` stands for `graph.commit()`.
    /// let commit = || Ok::<_, Infallible>(Commit::new(Generation::new(1), None));
    /// let committed = transport.change_latency(Samples::new(600), || Frame::ZERO, commit);
    /// assert!(committed.is_ok());
    /// assert_eq!(transport.latency(), Samples::new(600));
    /// assert_eq!(transport.deadline(), Some(Frame::new(600)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn change_latency<E>(
        &mut self,
        latency: Samples,
        mut reachable: impl FnMut() -> Frame,
        commit: impl FnOnce() -> Result<Commit, E>,
    ) -> Result<Commit, E> {
        // The ticket that runs is read before the frame. A graph taken between the two can only have
        // computed less far ahead than those that count here.
        self.graphs = self.graphs();
        let latency_before = self.latency();
        let computed = reachable() + latency_before;
        let is_longer = latency > self.graphs.newest_latency();
        let whole = WholeOnDrop(self);
        if is_longer {
            // Before the commit: a block that runs the new graph may be rendered as soon as it is
            // sent, and nothing that waits may start in a frame that graph has passed.
            whole.0.publish_until(computed);
        }
        // Caught so that a panic is entered too; it goes on below.
        let commit_result = panic::catch_unwind(AssertUnwindSafe(commit));
        // Entered before `reachable` is asked again, which may panic.
        match &commit_result {
            Ok(Ok(commit)) => whole.0.graphs.enter(*commit, latency),
            Ok(Err(_)) => {}
            Err(_) => whole.0.graphs.enter_panic(latency),
        }
        // A commit that panicked may have sent the graph.
        let may_be_sent = !matches!(commit_result, Ok(Err(_)));
        if may_be_sent {
            whole.0.longest_latency = whole.0.longest_latency.max(latency);
        }
        if may_be_sent || is_longer {
            let reachable_after = reachable();
            // Before the first block there is no graph before the new one. `reachable` still
            // returns 0 during that block, in which the renderer is seen to run a graph.
            let has_graph_before = reachable_after > Frame::ZERO || whole.0.graphs().has_running();
            let blocks = if may_be_sent && has_graph_before {
                MAX_BLOCKS_BEFORE_COMMIT_STARTS
            } else {
                0
            };
            let until_taken = Samples::new(whole.0.transport().max_block().get() * blocks);
            let to = reachable_after + until_taken + whole.0.latency();
            // With nothing cut from the nodes, no command before `to` moves: it only keeps those
            // given later from taking effect earlier.
            let computed = if is_longer { computed } else { to };
            whole.0.machine.postpone(computed, to);
        }
        drop(whole);
        commit_result.unwrap_or_else(|panic| panic::resume_unwind(panic))
    }

    /// Returns the graphs that may run, with the ticket that runs now entered.
    fn graphs(&self) -> Graphs {
        let mut graphs = self.graphs;
        if let Some(running) = &self.running {
            graphs.enter_running(running.get().generation);
        }
        graphs
    }

    /// Hands the nodes the transport with only the changes before `frame`.
    fn publish_until(&mut self, frame: Frame) {
        let cut = self.machine.transport().until(frame);
        if is_to_be_published(&cut, &self.publisher.current()) {
            self.publisher.publish(cut);
            self.notifiers.notify();
        }
    }

    /// Hands the machine's whole transport to the nodes, if they have another snapshot: after
    /// this their [revision](Transport::revision) is the machine's.
    fn publish_if_changed(&mut self) {
        let locate_id = last_locate_id(self.machine.transport());
        let is_moved = std::mem::replace(&mut *self.last_locate_id.lock(), locate_id) != locate_id;
        let is_changed = is_to_be_published(self.machine.transport(), &self.publisher.current());
        if is_changed {
            self.publisher.publish(self.machine.transport().clone());
        }
        // After both: who is notified may ask at once.
        if is_changed || is_moved {
            self.notifiers.notify();
        }
    }

    /// Ends the commands that took effect in the frames the graph has rendered: the first
    /// `rendered` of them, so those due before frame `rendered`.
    ///
    /// A command due on frame `rendered` itself still waits: nothing has computed it, and a
    /// longer latency may yet [move it](Self::change_latency).
    ///
    /// Read [`finished`](Self::finished) after each call. It allocates, so do not call it on the
    /// audio thread.
    ///
    /// # Examples
    ///
    /// A Play at the next bar, two seconds in at 120 beats a minute:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, CommandResult, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = transport.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
    ///
    /// transport.advance(Frame::new(48_000));
    /// assert!(transport.finished().is_empty()); // still waiting
    ///
    /// // Frame 96000 is the next to be rendered.
    /// transport.advance(Frame::new(96_000));
    /// assert!(transport.finished().is_empty());
    ///
    /// transport.advance(Frame::new(96_512));
    /// assert_eq!(transport.finished()[0].id, play);
    /// let applied = CommandResult::Applied { frame: Frame::new(96_000) };
    /// assert_eq!(transport.finished()[0].result, applied);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn advance(&mut self, rendered: Frame) {
        // The machine ends what is due on the frame it is given, or before.
        let Some(last) = rendered.get().checked_sub(1) else {
            return;
        };
        self.machine.advance(Frame::new(last));
        // Also if a panic in `change_latency` left the nodes without the commands it kept.
        self.publish_if_changed();
    }

    /// Returns the commands that ended in the last [`advance`](Self::advance), in the order they
    /// ended.
    ///
    /// See [`advance`](Self::advance) for an example.
    #[must_use]
    pub fn finished(&self) -> &[FinishedCommand] {
        self.machine.finished()
    }

    /// Returns how many commands wait.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.machine.pending()
    }

    /// Returns the frame of the next command that waits, or `None` if none waits for a frame.
    ///
    /// Use it to know when to call [`advance`](Self::advance): once that frame has been
    /// rendered, so with a count past it. `advance(deadline)` itself ends nothing due there. See
    /// [`change_latency`](Self::change_latency) for an example.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.machine.deadline()
    }

    /// Returns where the song was, is or will be on `frame`, or `None` if `frame` is older than
    /// the past that is kept.
    ///
    /// As [`Machine::position_at`].
    ///
    /// # Examples
    ///
    /// What is heard half a second behind, after the song has jumped:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::{Beat, Frame};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// let seek = Command::Seek { to: Beat::new(64.0), at: At::NextBlock };
    /// transport.command(seek, Frame::new(48_000))?;
    /// transport.advance(Frame::new(48_000));
    ///
    /// let heard = transport.position_at(Frame::new(24_000)).map(|position| position.beat);
    /// assert_eq!(heard, Some(Beat::new(1.0)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Option<Position> {
        self.machine.position_at(frame)
    }

    /// Returns the machine, to read what is queued and what played.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::Transport;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// assert_eq!(transport.machine().history_length(), Samples::new(2_880_000));
    /// ```
    #[must_use]
    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// Calls `change` with the machine and the first frame a command can reach, and hands what it
    /// changed to the nodes.
    ///
    /// `reachable` is as for [`command`](Self::command): `change` gets it with the latency added.
    /// Use it for what a [`Machine`] does and this type has no method for.
    ///
    /// The frame is that sum alone: it is not moved for the commands and commits given earlier.
    /// The machine does that itself: a command given here takes effect no earlier than its
    /// [earliest frame](Machine::earliest_frame), as [`Machine::command`] says, and one given
    /// through [`command`](Self::command) afterwards no earlier than it.
    ///
    /// The nodes are given the transport, and their background work is notified, only if
    /// `change` left the machine with another transport or another [revision] than before.
    ///
    /// If `change` puts in another [`Machine`], its numbers do not go on from the old one's: the
    /// nodes can then see a revision they have seen with another song. A node that keeps
    /// something for a revision must compare the transport as well.
    ///
    /// [revision]: Transport::revision
    ///
    /// # Examples
    ///
    /// Take back the commands that would undo a stop, then give the stop:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::{At, Command, StopMode, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let later = At::Frame(Frame::new(48_000));
    /// transport.command(Command::Play { at: later }, Frame::ZERO)?;
    ///
    /// let stop = Command::Stop { at: At::NextBlock, mode: StopMode::Stop };
    /// let taken_back = transport.update(Frame::ZERO, |machine, from| {
    ///     let cancelled = machine.cancel_undoing_if(&stop, from, |_, _| true);
    ///     let taken_back = cancelled.commands.len();
    ///     machine.command(stop, from).map(|_| taken_back)
    /// })?;
    /// assert_eq!(taken_back, 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn update<R>(
        &mut self,
        reachable: Frame,
        change: impl FnOnce(&mut Machine, Frame) -> R,
    ) -> R {
        let from = reachable + self.latency();
        let result = change(&mut self.machine, from);
        self.publish_if_changed();
        result
    }

    /// Returns the transport in force at the last [`advance`](Self::advance), with the changes
    /// queued after it.
    ///
    /// Use it to read what a [`Position`] does not say, such as the loop or the tempo map.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::TransportPublisher;
    /// use tutti_timeline::Transport;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// assert!(transport.transport().loop_region().is_none());
    /// ```
    #[must_use]
    pub fn transport(&self) -> &Transport {
        self.machine.transport()
    }
}

/// Whether nodes that have `theirs` are to be given `next`.
///
/// The revision says which edit of the song a snapshot has, also that one is a part of it: a new
/// one is published even if it compares equal, as `==` leaves the revision out. The songs are
/// compared as well for the two cases in which the number stays: a queued command has come due,
/// which changes the snapshot and makes no edit, and [`update`](TransportPublisher::update) was
/// used to put another [`Machine`] in, whose numbers can meet the old one's.
fn is_to_be_published(next: &Transport, theirs: &Transport) -> bool {
    next.revision() != theirs.revision() || next != theirs
}

/// Hands the nodes the whole transport again when dropped, also as a panic passes, if a part
/// of it was cut from them.
struct WholeOnDrop<'a>(&'a mut TransportPublisher);

impl Drop for WholeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.publish_if_changed();
    }
}

impl fmt::Debug for TransportPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportPublisher")
            .field("machine", &self.machine)
            .field("latency", &self.latency())
            .finish_non_exhaustive()
    }
}

impl From<&TransportPublisher> for TransportSource {
    fn from(transport: &TransportPublisher) -> Self {
        transport.source()
    }
}
