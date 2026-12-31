//! [`Graph`], the control side of a running graph.

use crate::builder::GraphBuilder;
use crate::lifetime::WireHistory;
use crate::link::{RendererLink, SentPlan, WiresAndLines};
use crate::nodes::Nodes;
use crate::store::Store;
use crate::transaction::{RemovedEntry, RemovedNode, TransactionRecord};
use crate::work::{NodeErrors, NodeListenerGuard, RefusedWork, WorkSender, drop_catching_panic};
use crate::workers::Workers;
use arc_lend::Collector;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_memory::Memory;
use tutti_graph_node::{
    Alignment, AudioInput, Declaration, Node, PortKind, PrepareContext, PrepareError, RenderConfig,
};
use tutti_graph_node::{BackgroundWork, Commit, Readiness, Running, RunningReader};
use tutti_graph_plan::{CompileError, compile};
use tutti_graph_render::{BuildError, Control, Instance, LineSnapshot, Metrics, NodeMetrics};
use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
use tutti_rt_notify::{Listener, Notifier};
use tutti_rt_panic::{Fuse, Fused};
use tutti_rt_seqlock::Generation;

/// An audio graph that you edit while it plays.
///
/// It holds the nodes and wires you want. An edit changes this value only; [`commit`](Self::commit)
/// sends every edit to the [`Renderer`](crate::Renderer), which takes them all at the start of one
/// block. No method waits for the audio thread. To make several edits all or none, use a
/// [`transaction`](Self::transaction).
///
/// Make one with [`Graph::builder`]. `F` is the sample type, `f32` or `f64`. An edit that returns
/// an error changes nothing.
///
/// Call [`reclaim`](Self::reclaim) now and then, for example once per screen frame, to free what
/// the renderer has finished with. Nothing in the graph runs on its own.
///
/// # Events across a commit
///
/// A commit loses no event and delivers none twice. When it removes an event wire, or changes the
/// delay on one, what was already sent over it still arrives. Until then those events count against
/// the receiving port's rate. A wire delivers only what was sent while it was there.
///
/// # Examples
///
/// A sine wave, computed at the sample rate that `prepare` is given:
///
/// ```
/// use std::f32::consts::TAU;
/// use tutti_graph::{
///     AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
///     PrepareError, Processor, Samples, Wire,
/// };
///
/// /// A sine wave at this many hertz.
/// struct Sine(f32);
///
/// struct SineProcessor {
///     out: AudioOutput,
///     phase: f32,
///     step: f32,
/// }
///
/// impl Node<f32> for Sine {
///     fn prepare(
///         &mut self,
///         cx: &mut PrepareContext<'_>,
///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
///         let mut declaration = Declaration::new();
///         let out = declaration.audio_output(ChannelMap::MONO);
///         let step = self.0 / cx.config().sample_rate().get() as f32;
///         Ok((declaration, Box::new(SineProcessor { out, phase: 0.0, step })))
///     }
/// }
///
/// impl Processor<f32> for SineProcessor {
///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
///         let mut out = io.audio_output(self.out);
///         for sample in out.plane_mut(0) {
///             *sample = (self.phase * TAU).sin();
///             self.phase = (self.phase + self.step).fract();
///         }
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
/// let sine = NodeKey::new(1);
/// let [out] = graph.add(sine, Sine(440.0))?.audio_outputs().indices()?;
/// let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
/// graph.connect(Wire::audio(Port::new(sine, out), speaker))?;
/// graph.commit()?;
///
/// let mut heard = Vec::new();
/// renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
/// assert_eq!(heard.len(), 64);
/// assert!(heard.iter().any(|&sample| sample > 0.5));
/// graph.reclaim();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Graph<F: Float> {
    topology: Topology,
    /// Whether an edit waits for a commit: the topology differs from what was last sent.
    edited: bool,
    nodes: Nodes<F>,
    store: Store<F>,
    renderer_link: RendererLink<F>,
    /// The cells the nodes named, each through a weak handle. The lock is for `Sync` alone (a
    /// `Collector` is not) and only `Debug` takes it.
    cells: Mutex<Collector>,
    workers: Workers,
    work_sender: WorkSender,
    work_and_readiness: BTreeMap<NodeKey, NodeWorkAndReadiness>,
    /// Work of nodes that the next commit takes out.
    removed_work_ids: Vec<u64>,
    /// The work of nodes that only commits the renderer has not taken hold. A replacing commit
    /// without such a node ends its work at once: no block will ever run it.
    unrendered_work_ids: BTreeSet<u64>,
    /// A record of each open [transaction](Self::transaction), the innermost last.
    open_transactions: Vec<TransactionRecord<F>>,
    /// The commit that is built and not sent: that of a [`PreparedCommit`], or one the renderer
    /// overtook, until it is discarded.
    prepared: Option<BuiltCommit<F>>,
    /// The works a send found the queue closed for, until they are dropped: their drop is code of
    /// the app.
    refused_works: Vec<RefusedWork>,
}

/// An instance built and not sent.
struct BuiltCommit<F: Float> {
    instance: Box<Instance<F>>,
    wires: WireHistory,
    sent_plan: SentPlan,
    base: Base<F>,
}

/// What an instance was built on, and so how it is sent and how it is discarded.
enum Base<F: Float> {
    /// Nothing waits: it follows the one last sent.
    Following { lines_before: LineSnapshot<F> },
    /// It takes the place of the one last sent, which waits.
    Replacing {
        state_of_last_send: WiresAndLines<F>,
        last_generation: Generation,
    },
}

/// What a transaction does when it ends, also by a panic.
struct TransactionGuard<'a, F: Float> {
    graph: &'a mut Graph<F>,
    is_kept: bool,
}

impl<F: Float> Drop for TransactionGuard<'_, F> {
    fn drop(&mut self) {
        if self.is_kept {
            self.graph.keep_transaction();
        } else {
            self.graph.undo_transaction();
        }
    }
}

/// What a node handed over when it was added.
#[derive(Default)]
pub(crate) struct NodeWorkAndReadiness {
    /// The work of a node that no commit has sent yet. The lock is for `Sync` alone.
    pub(crate) uncommitted_work: Option<Mutex<Box<dyn BackgroundWork>>>,
    /// The notifier of that work, if `prepare` asked for it.
    pub(crate) notifier: Option<(Notifier, Listener)>,
    /// What the queue knows the work by.
    pub(crate) queued_work_id: Option<u64>,
    /// Set by the queue once the work is gone, when no step will change what the node says.
    pub(crate) is_work_finished: Arc<AtomicBool>,
    /// Set once the node is removed for good, after which the queue reports nothing of it.
    pub(crate) is_node_removed: Arc<AtomicBool>,
    pub(crate) readiness: Option<Box<dyn Readiness>>,
    /// For a node without work that has a readiness: the queue keeps its listener for as long as
    /// this is here.
    pub(crate) _listener_guard: Option<NodeListenerGuard>,
}

impl NodeWorkAndReadiness {
    /// Has the queue report nothing of the node from now on. Not part of the drop, since the graph
    /// that is dropped has not removed its nodes.
    pub(crate) fn mark_removed(&self) {
        self.is_node_removed.store(true, Ordering::Release);
    }
}

impl Drop for NodeWorkAndReadiness {
    /// Both are code of the app, whose panic must not get out of an edit or the drop of the graph.
    fn drop(&mut self) {
        drop_catching_panic(self.uncommitted_work.take());
        drop_catching_panic(self.readiness.take());
    }
}

impl<F: Float> core::fmt::Debug for Graph<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Graph")
            .field("topology", &self.topology)
            .field("config", self.renderer_link.config())
            .field("memory", self.store.memory())
            .field("committed", &self.renderer_link.sent_generation())
            .field("edited", &self.edited)
            .field(
                "cells",
                &*self.cells.lock().unwrap_or_else(PoisonError::into_inner),
            )
            .finish_non_exhaustive()
    }
}

impl<F: Float> Graph<F> {
    /// Returns a builder with a default for every setting.
    pub fn builder() -> GraphBuilder<F> {
        GraphBuilder::new()
    }

    pub(crate) fn new(
        control: Control<F>,
        memory: Memory,
        workers: Workers,
        work_sender: WorkSender,
    ) -> Self {
        Self {
            topology: Topology::new(),
            edited: false,
            nodes: Nodes::new(),
            store: Store::new(memory),
            renderer_link: RendererLink::new(control),
            cells: Mutex::new(Collector::new()),
            workers,
            work_sender,
            work_and_readiness: BTreeMap::new(),
            removed_work_ids: Vec::new(),
            unrendered_work_ids: BTreeSet::new(),
            open_transactions: Vec::new(),
            prepared: None,
            refused_works: Vec::new(),
        }
    }

    /// Adds a node under `key`, and returns its ports.
    ///
    /// You choose the key, and use it to wire or remove the node later. The returned
    /// [`Declaration`] lists the node's ports.
    ///
    /// The node's [`prepare`](Node::prepare) runs now, on this thread, and may allocate. A panic in
    /// it is caught. Each reader it makes with [`PrepareContext::reader`] is noted, so that
    /// [`reclaim`](Self::reclaim) frees the old values.
    ///
    /// Like every edit, this takes effect at the next [`commit`](Self::commit).
    ///
    /// # Errors
    ///
    /// Returns [`AddError::Prepare`] if `prepare` fails or panics, or if the declaration fails its
    /// check ([`Declaration::check`]). Returns [`AddError::Edit`] if `key` is taken.
    ///
    /// Both give the node back, and the graph is unchanged.
    ///
    /// # Examples
    ///
    /// A second node under a taken key is refused, and handed back:
    ///
    /// ```
    /// # use tutti_graph::{ChannelMap, Declaration, Graph, Io, Node, NodeKey, PrepareContext,
    /// #     PrepareError, Processor};
    /// # struct Silent;
    /// # struct SilentProcessor;
    /// # impl Node<f32> for Silent {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         Ok((Declaration::new(), Box::new(SilentProcessor)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for SilentProcessor {
    /// #     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    /// # }
    /// use tutti_graph::AddError;
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// // `Silent` is a node with no ports.
    /// let ports = graph.add(NodeKey::new(1), Silent)?;
    /// assert!(ports.audio_outputs().is_empty());
    ///
    /// let error = graph.add(NodeKey::new(1), Silent).unwrap_err();
    /// assert!(matches!(error, AddError::Edit(..)));
    /// let node_again = error.into_node();
    /// graph.add(NodeKey::new(2), node_again)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add<N: Node<F> + 'static>(
        &mut self,
        key: NodeKey,
        node: N,
    ) -> Result<Declaration, AddError<F>> {
        // A cell `prepare` names stays named, through a weak handle, although the node is refused
        // here; that keeps no cell alive.
        let mut node: Box<dyn Node<F>> = Box::new(node);
        if self.topology.declaration(key).is_some() || self.topology.is_output(key) {
            return Err(AddError::Edit(EditError::DuplicateNode(key), node));
        }
        let config = *self.renderer_link.config();
        let cells = self.cells.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut cx = PrepareContext::new(&config, cells)
            .with_key(key)
            .with_notifiers(self.work_sender.notifiers_handle())
            .with_error_notifier(self.work_sender.error_notifier());
        let (declaration, processor) = match Fuse::new().run(|| node.prepare(&mut cx)) {
            Fused::Ran(Ok(prepared)) => prepared,
            Fused::Ran(Err(error)) => return Err(AddError::Prepare(error, node)),
            Fused::Panicked(_) | Fused::AlsoPanicked(_) | Fused::Skipped => {
                return Err(AddError::Prepare(PrepareError::Panicked, node));
            }
        };
        let error_receiver = cx.take_error_receiver();
        let notifier = cx.into_notifier();
        if let Err(error) = declaration.check() {
            return Err(AddError::Prepare(error.into(), node));
        }
        if let Err(error) = self.topology.add_node(key, declaration.clone()) {
            return Err(AddError::Edit(error, node));
        }
        // Only now, since a node that is refused keeps its work for another try.
        let work_and_readiness = match Fuse::new().run(|| (node.readiness(), node.take_work())) {
            Fused::Ran((readiness, work)) => {
                // A node's notification asks its work, or, with none, goes to who waits for its
                // readiness. A node with neither has nobody to notify: the listener is dropped,
                // which closes the notifier.
                let (notifier, listener) = match (work.is_some(), readiness.is_some()) {
                    (true, _) => (notifier, None),
                    (false, true) => (None, notifier.map(|(_, listener)| listener)),
                    (false, false) => (None, None),
                };
                NodeWorkAndReadiness {
                    notifier,
                    uncommitted_work: work.map(Mutex::new),
                    queued_work_id: None,
                    is_work_finished: Arc::default(),
                    is_node_removed: Arc::default(),
                    readiness,
                    _listener_guard: listener
                        .and_then(|listener| self.work_sender.add_node_listener(listener)),
                }
            }
            Fused::Panicked(_) | Fused::AlsoPanicked(_) | Fused::Skipped => {
                // It was added just now, and has no wires.
                let _ = self.topology.remove(key);
                return Err(AddError::Prepare(PrepareError::Panicked, node));
            }
        };
        let node_errors = error_receiver.map(|receiver| NodeErrors {
            key,
            receiver,
            is_node_removed: Arc::clone(&work_and_readiness.is_node_removed),
        });
        self.nodes.insert(key, processor, &declaration);
        self.work_and_readiness.insert(key, work_and_readiness);
        self.record_added_key(key);
        if let Some(node_errors) = node_errors {
            match self.open_transactions.last_mut() {
                // An undone node's errors are not reported.
                Some(record) => record.added_node_errors.push(node_errors),
                None => self.work_sender.add_error_receiver(node_errors),
            }
        }
        self.edited = true;
        Ok(declaration)
    }

    /// Adds an output of the graph under `key`, with the channels of `map`.
    ///
    /// An *output* is where sound leaves the graph, such as your speakers. Wire sources into the
    /// returned port. The renderer hands you the output's samples after every block. Outputs and
    /// nodes share one set of keys.
    ///
    /// Outputs are lined up in time: one whose paths are shorter than the longest is delayed. A new
    /// output that is delayed, under a new key, starts with its delay of silence, also when its
    /// source is heard already in another output.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::DuplicateNode`] if `key` is taken. The graph is unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, EditError, Graph, NodeKey};
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// graph.add_output(NodeKey::new(1), ChannelMap::STEREO)?;
    /// let taken = graph.add_output(NodeKey::new(1), ChannelMap::MONO);
    /// assert_eq!(taken.unwrap_err(), EditError::DuplicateNode(NodeKey::new(1)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_output(
        &mut self,
        key: NodeKey,
        map: ChannelMap,
    ) -> Result<Port<AudioInput>, EditError> {
        let port = self.topology.add_output(key, map)?;
        self.record_added_key(key);
        self.edited = true;
        Ok(port)
    }

    /// Removes the node or output `key`, and every wire to and from it.
    ///
    /// The node keeps playing until the renderer takes the next commit. Its processor is then
    /// dropped on an ordinary thread, never on the audio thread.
    ///
    /// A node that no commit has sent is dropped by this call, on this thread. Inside a
    /// [`transaction`](Self::transaction) the graph keeps a removed node until the transaction
    /// ends.
    ///
    /// A node that asked for a [final call](Declaration::set_final_call) gets
    /// [`Processor::end`](crate::Processor::end) in one last block over the old wires. That commit
    /// is then taken one block later than usual.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`] if there is no such node or output. The graph is
    /// unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey};
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// let key = NodeKey::new(1);
    /// graph.add_output(key, ChannelMap::MONO)?;
    /// graph.remove(key)?;
    /// assert!(graph.remove(key).is_err()); // It is already gone.
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use = "a removal of a key that is not in the graph is refused"]
    pub fn remove(&mut self, key: NodeKey) -> Result<(), EditError> {
        // Only a transaction keeps what is removed, and so has to know what it was.
        let declaration = match self.open_transactions.last() {
            Some(_) => self.topology.declaration(key).cloned(),
            None => None,
        };
        let wires = self.topology.remove_with_wires(key)?;
        self.edited = true;
        let entry = self.nodes.remove(key);
        let work_and_readiness = self.work_and_readiness.remove(&key);
        if let Some(work_and_readiness) = &work_and_readiness {
            self.removed_work_ids
                .extend(work_and_readiness.queued_work_id);
        }
        let (Some(record), Some(declaration)) = (self.open_transactions.last_mut(), declaration)
        else {
            drop_catching_panic(entry);
            if let Some(work_and_readiness) = work_and_readiness {
                work_and_readiness.mark_removed();
                // Catches its own.
                drop(work_and_readiness);
            }
            return Ok(());
        };
        let removed = match (entry, work_and_readiness) {
            (Some(entry), Some(work_and_readiness)) => Some(RemovedEntry::Node(RemovedNode {
                declaration,
                entry,
                work_and_readiness,
            })),
            // An output is all its channel map.
            _ => declaration
                .audio_inputs()
                .iter()
                .map(|(_, map)| RemovedEntry::Output(*map))
                .next(),
        };
        if let Some(removed) = removed {
            for wire in wires {
                record.record_wire_edit(wire, true);
            }
            // Handed back if this transaction added it, so that no undo brings it back.
            if let Some(entry_to_drop) = record.record_removed_key(key, removed) {
                entry_to_drop.discard();
            }
        }
        Ok(())
    }

    /// Adds `wire`, from a source to an input.
    ///
    /// Several wires into one input are summed, in the order of their sources' keys.
    ///
    /// # Errors
    ///
    /// Returns [`EditError`] if a node or port is unknown, the channels of the two ends differ, the
    /// wire is already there, or it would close a loop. The graph is unchanged.
    ///
    /// # Examples
    ///
    /// Wires carry audio or *events* (MIDI packets). Here one node sends a note-on at the start of
    /// every block, and another turns each event into a click:
    ///
    /// ```
    /// use tutti_graph::{
    ///     ChannelMap, Declaration, EventInput, EventOutput, FixedRate, Graph, Io, MaxBlock, Node,
    ///     NodeKey, Port, PrepareContext, PrepareError, Processor, Samples, Ump, Wire,
    /// };
    ///
    /// /// A note on at the start of every block.
    /// struct Notes;
    ///
    /// impl Node<f32> for Notes {
    ///     fn prepare(
    ///         &mut self,
    ///         _: &mut PrepareContext<'_>,
    ///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    ///         let mut declaration = Declaration::new();
    ///         let out = declaration.event_output(FixedRate::new(1).unwrap());
    ///         Ok((declaration, Box::new(NotesProcessor(out))))
    ///     }
    /// }
    ///
    /// struct NotesProcessor(EventOutput);
    ///
    /// impl Processor<f32> for NotesProcessor {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let note_on = Ump::masked([0x2090_3c64, 0, 0, 0]);
    ///         let _ = io.event_output(self.0).push_at(Samples::ZERO, note_on);
    ///     }
    /// }
    ///
    /// /// A click on every frame an event arrives at.
    /// struct Clicks;
    ///
    /// impl Node<f32> for Clicks {
    ///     fn prepare(
    ///         &mut self,
    ///         _: &mut PrepareContext<'_>,
    ///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    ///         let mut declaration = Declaration::new();
    ///         let input = declaration.event_input();
    ///         let out = declaration.audio_output(ChannelMap::MONO);
    ///         Ok((declaration, Box::new(ClicksProcessor(input, out))))
    ///     }
    /// }
    ///
    /// struct ClicksProcessor(EventInput, tutti_graph::AudioOutput);
    ///
    /// impl Processor<f32> for ClicksProcessor {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let mut frames = [false; 64];
    ///         for event in io.event_input(self.0).iter() {
    ///             frames[event.offset.get()] = true;
    ///         }
    ///         let mut out = io.audio_output(self.1);
    ///         for (sample, &click) in out.plane_mut(0).iter_mut().zip(&frames) {
    ///             *sample = if click { 1.0 } else { 0.0 };
    ///         }
    ///     }
    /// }
    ///
    /// let parts = Graph::<f32>::builder()
    ///     .max_block(MaxBlock::new(Samples::new(64)).unwrap())
    ///     .workers(0)
    ///     .build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// let notes = graph.add(NodeKey::new(1), Notes)?;
    /// let clicks = graph.add(NodeKey::new(2), Clicks)?;
    /// let [notes_out] = notes.event_outputs().indices()?;
    /// let [clicks_in] = clicks.event_inputs().indices()?;
    /// let [clicks_out] = clicks.audio_outputs().indices()?;
    /// let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    /// graph.connect(Wire::event(
    ///     Port::new(NodeKey::new(1), notes_out),
    ///     Port::new(NodeKey::new(2), clicks_in),
    /// ))?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(2), clicks_out), speaker))?;
    /// graph.commit()?;
    ///
    /// let mut heard = Vec::new();
    /// renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    /// assert_eq!(heard[0], 1.0);
    /// assert!(heard[1..].iter().all(|&sample| sample == 0.0));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn connect(&mut self, wire: Wire) -> Result<(), EditError> {
        self.topology.connect(wire)?;
        self.record_wire_edit(wire, false);
        self.edited = true;
        Ok(())
    }

    /// [Connects](Self::connect) every wire of `wires`, or none of them.
    ///
    /// # Errors
    ///
    /// Returns the error [`connect`](Self::connect) gives for the first wire it refuses, which
    /// names the wire or its end. The graph then has the wires it had before the call.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Wire};
    /// # use tutti_graph::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};
    /// # struct Source;
    /// # struct SourceProcessor;
    /// # impl Node<f32> for Source {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         declaration.audio_output(ChannelMap::MONO);
    /// #         Ok((declaration, Box::new(SourceProcessor)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for SourceProcessor {
    /// #     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    /// # }
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// // `Source` is a node with one mono output.
    /// let mut source = |key| {
    ///     let key = NodeKey::new(key);
    ///     let [out] = graph.add(key, Source)?.audio_outputs().indices()?;
    ///     Ok::<_, Box<dyn std::error::Error>>(Port::new(key, out))
    /// };
    /// let (left, right) = (source(1)?, source(2)?);
    /// let out = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    /// let other = graph.add_output(NodeKey::new(4), ChannelMap::MONO)?;
    ///
    /// graph.connect_all([Wire::audio(left, out), Wire::audio(right, other)])?;
    /// // The second wire is there already, so the first is not added either.
    /// let twice = [Wire::audio(left, other), Wire::audio(left, out)];
    /// assert!(graph.connect_all(twice).is_err());
    /// assert!(!graph.disconnect(Wire::audio(left, other))?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn connect_all(&mut self, wires: impl IntoIterator<Item = Wire>) -> Result<(), EditError> {
        let was_edited = self.edited;
        let mut connected_wires = Vec::new();
        for wire in wires {
            if let Err(error) = self.connect(wire) {
                for wire in connected_wires {
                    // It was connected just now, so its ports are there.
                    let _ = self.topology.disconnect(wire);
                }
                self.edited = was_edited;
                return Err(error);
            }
            connected_wires.push(wire);
        }
        Ok(())
    }

    /// Wires the main audio output of `from` to the main audio input of `to`, and returns the
    /// wire.
    ///
    /// Of several ports it takes the first the node added, an in-place port before any other, and
    /// never a control input: see [main ports](Declaration#main-ports). The wire names the two
    /// ports it took. For any other port, such as a side chain or a control input, use
    /// [`connect`](Self::connect).
    ///
    /// `to` may be an output of the graph, under the key [`add_output`](Self::add_output) was
    /// given. Keep the wire to [`disconnect`](Self::disconnect) it.
    ///
    /// # Errors
    ///
    /// The graph is unchanged.
    ///
    /// - [`EditError::UnknownNode`] if the graph has no node or output `from` or `to`.
    /// - [`EditError::NoMainPort`] if `from` has no main audio output, or `to` no main audio
    ///   input.
    /// - [`EditError::ChannelMismatch`], [`EditError::DuplicateWire`] or [`EditError::Cycle`], as
    ///   from [`connect`](Self::connect).
    ///
    /// # Examples
    ///
    /// A source wired to a speaker, and unwired again:
    ///
    /// ```
    /// # use tutti_graph::{ChannelMap, Declaration, Graph, Io, Node, NodeKey, PrepareContext,
    /// #     PrepareError, Processor};
    /// # struct Source;
    /// # impl Node<f32> for Source {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         declaration.audio_output(ChannelMap::MONO);
    /// #         Ok((declaration, Box::new(Source)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for Source {
    /// #     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    /// # }
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// // `Source` is a node with one mono output.
    /// let (source, speaker) = (NodeKey::new(1), NodeKey::new(2));
    /// graph.add(source, Source)?;
    /// graph.add_output(speaker, ChannelMap::MONO)?;
    ///
    /// let wire = graph.connect_audio(source, speaker)?;
    /// assert_eq!(wire.endpoints(), (source, speaker));
    /// assert!(graph.disconnect(wire)?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn connect_audio(&mut self, from: NodeKey, to: NodeKey) -> Result<Wire, EditError> {
        let (source, sink) = (self.declaration(from)?, self.declaration(to)?);
        let output = source
            .main_audio_output()
            .ok_or_else(|| no_main_port(from, PortKind::AudioOutput))?;
        let input = sink
            .main_audio_input()
            .ok_or_else(|| no_main_port(to, PortKind::AudioInput))?;
        let wire = Wire::audio(Port::new(from, output), Port::new(to, input));
        self.connect(wire)?;
        Ok(wire)
    }

    /// Wires the main event output of `from` to the main event input of `to`, and returns the
    /// wire.
    ///
    /// Of several ports it takes the first the node added, an in-place port before any other: see
    /// [main ports](Declaration#main-ports). The wire names the two ports it took. For any other
    /// port, use [`connect`](Self::connect).
    ///
    /// Keep the wire to [`disconnect`](Self::disconnect) it. An output of the graph takes no
    /// events.
    ///
    /// # Errors
    ///
    /// The graph is unchanged.
    ///
    /// - [`EditError::UnknownNode`] if the graph has no node or output `from` or `to`.
    /// - [`EditError::NoMainPort`] if `from` has no main event output, or `to` no main event
    ///   input.
    /// - [`EditError::DuplicateWire`] or [`EditError::Cycle`], as from [`connect`](Self::connect).
    ///
    /// # Examples
    ///
    /// Events sent from a keyboard to an instrument:
    ///
    /// ```
    /// # use tutti_graph::{Declaration, FixedRate, Graph, Io, Node, NodeKey, PrepareContext,
    /// #     PrepareError, Processor};
    /// # struct Keyboard;
    /// # struct Instrument;
    /// # struct Idle;
    /// # impl Node<f32> for Keyboard {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         declaration.event_output(FixedRate::new(16).unwrap());
    /// #         Ok((declaration, Box::new(Idle)))
    /// #     }
    /// # }
    /// # impl Node<f32> for Instrument {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         declaration.event_input();
    /// #         Ok((declaration, Box::new(Idle)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for Idle {
    /// #     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    /// # }
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// // `Keyboard` has one event output, and `Instrument` one event input.
    /// let (keyboard, instrument) = (NodeKey::new(1), NodeKey::new(2));
    /// graph.add(keyboard, Keyboard)?;
    /// graph.add(instrument, Instrument)?;
    ///
    /// let wire = graph.connect_events(keyboard, instrument)?;
    /// assert!(graph.topology().contains_wire(wire));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn connect_events(&mut self, from: NodeKey, to: NodeKey) -> Result<Wire, EditError> {
        let (source, sink) = (self.declaration(from)?, self.declaration(to)?);
        let output = source
            .main_event_output()
            .ok_or_else(|| no_main_port(from, PortKind::EventOutput))?;
        let input = sink
            .main_event_input()
            .ok_or_else(|| no_main_port(to, PortKind::EventInput))?;
        let wire = Wire::event(Port::new(from, output), Port::new(to, input));
        self.connect(wire)?;
        Ok(wire)
    }

    /// The declaration of the node or output `key`.
    fn declaration(&self, key: NodeKey) -> Result<&Declaration, EditError> {
        self.topology
            .declaration(key)
            .ok_or(EditError::UnknownNode(key))
    }

    /// Removes `wire`, and returns `false` if it was not there.
    ///
    /// Events already sent over an event wire still arrive after it is removed. A node that asked
    /// for a [final call](Declaration::set_final_call), and stays, first gets
    /// [`release`](crate::Processor::release) on the removed wire, so it can end its notes. That
    /// commit is then taken one block later than usual.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`] or [`EditError::UnknownPort`] if `wire` names what the
    /// graph does not have. The graph is unchanged.
    ///
    /// # Examples
    ///
    /// Removing a wire that is not there is not an error:
    ///
    /// ```
    /// # use tutti_graph::{ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
    /// #     PrepareError, Processor, Wire};
    /// # struct Source;
    /// # struct SourceProcessor;
    /// # impl Node<f32> for Source {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         declaration.audio_output(ChannelMap::MONO);
    /// #         Ok((declaration, Box::new(SourceProcessor)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for SourceProcessor {
    /// #     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    /// # }
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// // `Source` is a node with one mono output.
    /// let node = NodeKey::new(1);
    /// let [out] = graph.add(node, Source)?.audio_outputs().indices()?;
    /// let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// let wire = Wire::audio(Port::new(node, out), speaker);
    ///
    /// graph.connect(wire)?;
    /// assert!(graph.disconnect(wire)?);
    /// assert!(!graph.disconnect(wire)?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn disconnect(&mut self, wire: Wire) -> Result<bool, EditError> {
        let removed = self.topology.disconnect(wire)?;
        if removed {
            self.record_wire_edit(wire, true);
        }
        self.edited |= removed;
        Ok(removed)
    }

    /// Sends every edit to the renderer, and returns a ticket for them.
    ///
    /// The renderer takes them at the start of a block. Ask [`is_running`](Self::is_running) with
    /// the [`generation`](Commit::generation) to know when. With no edit since the last commit,
    /// nothing is sent and the last ticket comes back.
    ///
    /// This call also frees the previous version that the renderer gave back;
    /// [`reclaim`](Self::reclaim) frees the rest.
    ///
    /// # Replacing a commit
    ///
    /// If the renderer has not taken the last commit yet, this one takes its place. The renderer
    /// goes from the version it has straight to the newest, and
    /// [`replaced`](Commit::replaced) names the commit it never runs. Sound, node states and
    /// delay lines carry on as if that commit had not been made.
    ///
    /// If the renderer is in the middle of taking the last commit, nothing is replaced: this one
    /// follows it, in a later block.
    ///
    /// # When it starts
    ///
    /// The first block of a commit begins at most three of the largest blocks
    /// ([`MAX_BLOCKS_BEFORE_COMMIT_STARTS`](crate::MAX_BLOCKS_BEFORE_COMMIT_STARTS)) after
    /// [`Metrics::frames_rendered`](crate::Metrics::frames_rendered) as read when `commit`
    /// returns. A graph needs a last block of its own if the next one lacks a node of it that has
    /// a final call, or releases a wire. It is three blocks only if the renderer was then
    /// rendering such a last block for the commit ahead of this one, and needs another for this
    /// one. With only one of the two it is at most two, and with neither at most one. What a
    /// replaced commit removed counts for the commit that replaced it.
    ///
    /// # What it costs
    ///
    /// Every commit builds the whole graph again, however small the edit. With 1,000 sources into
    /// one bus that is about 2.5 ms. With 10,000 nodes it is about 85 ms to 650 ms, by the shape
    /// of the graph: the time grows faster than the graph. So make all your edits and then one
    /// commit.
    ///
    /// A commit that replaces one builds once, as any other. One that meets the renderer in the
    /// middle of taking the last may build twice.
    ///
    /// # Threads
    ///
    /// Call it from any thread but the audio thread: it allocates, and it takes as long as above.
    /// It never waits for the renderer to render.
    ///
    /// # Errors
    ///
    /// On an error nothing is sent, the sound plays on as it was, and your edits wait for the next
    /// commit. A commit that was not taken yet still is sent.
    ///
    /// - [`CommitError::InTransaction`] inside a [`transaction`](Self::transaction).
    /// - [`CommitError::Compile`] if the graph cannot be turned into a plan of work.
    /// - [`CommitError::Build`] if it does not fit in memory, for example past
    ///   [`memory_limit`](crate::GraphBuilder::memory_limit).
    /// - [`CommitError::Disconnected`] if the renderer is dropped.
    ///
    /// A commit that replaces one needs room for the waiting one too. So near the memory limit it
    /// can fail where one commit of all the edits would fit. It goes through once the renderer has
    /// taken the waiting one.
    ///
    /// # Examples
    ///
    /// A commit made before the renderer took the last one replaces it:
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    /// let first = graph.commit()?;
    /// graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// let second = graph.commit()?;
    /// assert_eq!(second.replaced, Some(first.generation));
    ///
    /// let mut outputs = 0;
    /// renderer.render(Samples::new(64), |_, _, _| outputs += 1);
    /// assert_eq!(outputs, 2);
    /// // What the first commit asked for is running too, as part of the second.
    /// assert!(graph.is_running(second.generation) && graph.is_running(first.generation));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// The order in which nodes are computed follows how long each took last time. It changes how
    /// the work is shared among threads, never the sound.
    pub fn commit(&mut self) -> Result<Commit, CommitError> {
        loop {
            let sent = self.prepare_commit()?.send();
            // At once, as what was displaced may hold much memory.
            self.free_discarded();
            match sent {
                Ok(commit) => return Ok(commit),
                Err(SendError::Disconnected) => return Err(CommitError::Disconnected),
                // What it was built on is gone: build it again, to follow what the renderer took.
                Err(SendError::Overtaken) => {}
            }
        }
    }

    /// Builds what [`commit`](Self::commit) would send, to be sent by
    /// [`PreparedCommit::send`].
    ///
    /// Use the two to keep a lock of your own only while the graph is handed over, and not while it
    /// is built. This call does the slow part: it frees what the renderer gave back and what the
    /// last send displaced, which drops processors, and builds the graph. `send` runs no code of
    /// the app, drops no processor and takes a time that does not grow with the graph.
    ///
    /// The [`PreparedCommit`] borrows the graph, so no edit comes between the two. If it is
    /// dropped unsent, nothing is sent, the sound plays on as it was, and your edits wait for the
    /// next commit.
    ///
    /// # Errors
    ///
    /// As [`commit`](Self::commit), but for [`CommitError::Disconnected`], which `send` returns.
    ///
    /// # Examples
    ///
    /// A lock that another thread takes to read where the song is, taken for the send alone:
    ///
    /// ```
    /// use std::sync::Mutex;
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, SendError};
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, _renderer) = (parts.graph, parts.renderer);
    /// let shared = Mutex::new(Vec::new());
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    ///
    /// let commit = loop {
    ///     // Without the lock.
    ///     let prepared = graph.prepare_commit()?;
    ///     let mut sent_so_far = shared.lock().unwrap();
    ///     match prepared.send() {
    ///         Ok(commit) => {
    ///             sent_so_far.push(commit.generation);
    ///             break commit;
    ///         }
    ///         // The renderer took the commit that this one was to replace: build it again.
    ///         Err(SendError::Overtaken) => {}
    ///         Err(error) => return Err(error.into()),
    ///     }
    /// };
    /// assert_eq!(*shared.lock().unwrap(), [commit.generation]);
    /// // Without the lock, when it suits you.
    /// graph.reclaim();
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn prepare_commit(&mut self) -> Result<PreparedCommit<'_, F>, CommitError> {
        if !self.open_transactions.is_empty() {
            return Err(CommitError::InTransaction);
        }
        self.discard_prepared();
        self.free_discarded();
        let mut new_works = Vec::new();
        if self.edited {
            self.build_commit()?;
            let uncommitted = self.work_and_readiness.iter();
            let uncommitted = uncommitted.filter(|(_, work)| work.uncommitted_work.is_some());
            new_works.extend(uncommitted.map(|(&key, _)| key));
            self.renderer_link.reserve_for_send();
        }
        Ok(PreparedCommit {
            graph: self,
            new_works,
            is_discarded_on_drop: true,
        })
    }

    /// Builds the instance of the edits into `prepared`.
    fn build_commit(&mut self) -> Result<(), CommitError> {
        self.renderer_link.take_back(&mut self.store);
        self.renderer_link.record_adoption();
        // A plan the renderer has not taken is replaced: this one is built as if it had never
        // been sent.
        let last_generation = self.renderer_link.sent_generation();
        let base = match self.renderer_link.rewind_last_send(&mut self.store) {
            Some(state_of_last_send) => Base::Replacing {
                state_of_last_send,
                last_generation,
            },
            None => Base::Following {
                lines_before: self.store.lines(),
            },
        };
        match self.build_instance() {
            Ok((instance, wires, sent_plan)) => {
                self.end_removed_works_at(instance.generation());
                self.prepared = Some(BuiltCommit {
                    instance,
                    wires,
                    sent_plan,
                    base,
                });
                Ok(())
            }
            Err(error) => {
                self.restore_base(base);
                Err(error)
            }
        }
    }

    /// The instance of the graph as it is, its event wires and the figures of its plan.
    fn build_instance(&mut self) -> Result<(Box<Instance<F>>, WireHistory, SentPlan), CommitError> {
        let (generation, mut pending) = self
            .renderer_link
            .prepare(&self.topology, |key| self.nodes.add_number_of(key));
        let plan = compile(&self.topology, pending.lifetimes(), &self.nodes.weights())?;
        let mut instance = self.store.build(
            plan,
            self.renderer_link.control(),
            &self.nodes.handles(),
            generation,
        )?;
        instance.set_commit_notifiers(self.work_sender.commit_notifiers());
        match self
            .renderer_link
            .finish_instance(&mut instance, &mut pending)
        {
            // Its history alone: the rest is freed here, not in the send.
            Ok(sent_plan) => Ok((Box::new(instance), pending.into_history(), sent_plan)),
            Err(error) => {
                self.store.free(instance);
                Err(CommitError::Build(error))
            }
        }
    }

    /// Takes the lines and wires back to what they were before an instance was built on `base`.
    fn restore_base(&mut self, base: Base<F>) {
        match base {
            Base::Following { lines_before } => self.store.restore_lines(lines_before),
            Base::Replacing {
                state_of_last_send, ..
            } => self
                .renderer_link
                .restore_last_send(state_of_last_send, &mut self.store),
        }
    }

    /// Frees the instance that was built and not sent, and leaves the graph as it was before.
    fn discard_prepared(&mut self) {
        if let Some(built) = self.prepared.take() {
            self.restore_base(built.base);
            // Every node of it is in the graph or in an instance that was sent, so this drops
            // none.
            self.store.free(*built.instance);
        }
    }

    /// Frees what sends put aside.
    fn free_discarded(&mut self) {
        self.renderer_link.free_discarded(&mut self.store);
        self.refused_works.clear();
    }

    /// Hands over the instance in `prepared`, with the works of the nodes `new_works`. It drops
    /// nothing that is code of the app.
    fn send_prepared(&mut self, new_works: &[NodeKey]) -> Result<Commit, SendError> {
        let Some(built) = self.prepared.take() else {
            return Ok(Commit::new(self.renderer_link.sent_generation(), None));
        };
        let BuiltCommit {
            instance,
            wires,
            sent_plan,
            base,
        } = built;
        let generation = instance.generation();
        let replaced = match base {
            Base::Replacing {
                state_of_last_send,
                last_generation,
            } => {
                if let Err((instance, wires)) = self
                    .renderer_link
                    .replace_pending(instance, wires, sent_plan)
                {
                    // Kept, to be discarded by a call that may take its time.
                    self.prepared = Some(BuiltCommit {
                        instance,
                        wires,
                        sent_plan,
                        base: Base::Replacing {
                            state_of_last_send,
                            last_generation,
                        },
                    });
                    if !self.renderer_link.is_renderer_dropped() {
                        return Err(SendError::Overtaken);
                    }
                    self.cancel_removed_works();
                    return Err(SendError::Disconnected);
                }
                self.renderer_link.discard_state(state_of_last_send);
                for work_id in &self.removed_work_ids {
                    if self.unrendered_work_ids.remove(work_id) {
                        self.work_sender.cancel(*work_id);
                    }
                }
                Some(last_generation)
            }
            Base::Following { lines_before } => {
                let sent = self
                    .renderer_link
                    .send(instance, wires, sent_plan, lines_before);
                if sent.is_err() {
                    self.cancel_removed_works();
                    return Err(SendError::Disconnected);
                }
                // The renderer has taken all that was sent before this one.
                self.unrendered_work_ids.clear();
                None
            }
        };
        self.mark_edits_sent(new_works);
        let commit = Commit::new(generation, replaced);
        Ok(commit.with_interrupts_sound(sent_plan.interrupts_sound()))
    }

    /// Has the works of the removed nodes end now, as no renderer is left to take a commit.
    fn cancel_removed_works(&mut self) {
        self.work_sender.cancel_removed_works();
        self.removed_work_ids.clear();
    }

    /// Has the works of the removed nodes end once the plan `generation` is taken. Said before
    /// the send, so that the queue finds it when the renderer takes it.
    fn end_removed_works_at(&mut self, generation: Generation) {
        for &work_id in &self.removed_work_ids {
            self.work_sender.remove_at_commit(work_id, generation);
        }
    }

    /// Takes the edits as sent, and hands the queue the work of the new nodes, those of
    /// `new_works`.
    fn mark_edits_sent(&mut self, new_works: &[NodeKey]) {
        self.edited = false;
        // The queue gets the work of a node only once the node is sent, so that an edit taken
        // back before that starts no work.
        for &key in new_works {
            let Some(work_and_readiness) = self.work_and_readiness.get_mut(&key) else {
                continue;
            };
            if let Some(work) = work_and_readiness.uncommitted_work.take() {
                let work = work.into_inner().unwrap_or_else(PoisonError::into_inner);
                let is_finished = Arc::clone(&work_and_readiness.is_work_finished);
                let added = self.work_sender.add(
                    key,
                    work,
                    work_and_readiness.notifier.take(),
                    is_finished,
                    Arc::clone(&work_and_readiness.is_node_removed),
                );
                match added {
                    Ok(work_id) => {
                        work_and_readiness.queued_work_id = Some(work_id);
                        self.unrendered_work_ids.insert(work_id);
                    }
                    Err(refused) => self.refused_works.push(refused),
                }
            }
        }
        self.removed_work_ids.clear();
    }

    /// Makes several edits, all or none.
    ///
    /// `edit` gets the graph and edits it. If it returns `Ok`, the edits stay, and wait for a
    /// [`commit`](Self::commit) like any other. If it returns `Err`, they are undone, and `?`
    /// inside it does that on the first failure. Edits made before the call stay either way.
    ///
    /// A panic in `edit` undoes its edits too, and then goes on.
    ///
    /// `edit` edits this graph, and must not swap or replace it, as [`std::mem::swap`] would: a
    /// graph moved out stays in the transaction.
    ///
    /// Undoing sends nothing to the renderer, which plays on without a gap. A removed node comes
    /// back as it was, with what it has played so far, its background work and its
    /// [`Readiness`], and its `prepare` does not run again. A node that `edit` added is dropped on
    /// this thread, and a panic in the drop is caught.
    ///
    /// A transaction inside another is kept or undone by itself. Undoing the outer one undoes it
    /// too.
    ///
    /// # Commits
    ///
    /// [`commit`](Self::commit) returns [`CommitError::InTransaction`] inside `edit`, so what a
    /// transaction may still undo is never heard. Commit after it.
    ///
    /// # What `prepare` changed outside the graph
    ///
    /// Only the graph is put back. Suppose a new node shares a handle with a node of the graph,
    /// and its `prepare` wrote its [notifier](PrepareContext::notifier) there. The handle then
    /// keeps a notifier that reaches no work.
    ///
    /// So let a handle that several nodes share keep a list of notifiers, or refuse a second
    /// `prepare` while the first processor lives.
    ///
    /// A work can also write its own notifier to the handle each time it is asked. Undoing asks it
    /// only for a removed node that comes back and that a commit had sent.
    ///
    /// # Errors
    ///
    /// Returns the error of `edit`.
    ///
    /// # Examples
    ///
    /// An edit is made, and then a node is replaced, which fails half way:
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
    /// # use tutti_graph::{AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor};
    /// # struct Constant(f32);
    /// # struct ConstantProcessor(AudioOutput, f32);
    /// # impl Node<f32> for Constant {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut declaration = Declaration::new();
    /// #         let out = declaration.audio_output(ChannelMap::MONO);
    /// #         Ok((declaration, Box::new(ConstantProcessor(out, self.0))))
    /// #     }
    /// # }
    /// # impl Processor<f32> for ConstantProcessor {
    /// #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    /// #         io.audio_output(self.0).plane_mut(0).fill(self.1);
    /// #     }
    /// # }
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// // `Constant` is a node that writes one value to its mono output.
    /// let (source, speaker) = (NodeKey::new(1), NodeKey::new(2));
    /// graph.add(source, Constant(0.5))?;
    /// graph.add_output(speaker, ChannelMap::MONO)?;
    /// graph.connect_audio(source, speaker)?;
    ///
    /// let replaced = graph.transaction(|graph| {
    ///     graph.remove(source)?;
    ///     graph.add(source, Constant(0.25))?;
    ///     graph.add(speaker, Constant(1.0))?; // Refused: the key is taken.
    ///     Ok::<_, Box<dyn std::error::Error>>(())
    /// });
    /// assert!(replaced.is_err());
    /// graph.commit()?;
    ///
    /// // What was there before the transaction is heard.
    /// let mut heard = Vec::new();
    /// renderer.render(Samples::new(16), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    /// assert_eq!(heard, [0.5; 16]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn transaction<T, E>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let record = TransactionRecord::new(self.removed_work_ids.len(), self.edited);
        self.open_transactions.push(record);
        let mut guard = TransactionGuard {
            graph: self,
            is_kept: false,
        };
        let result = edit(guard.graph);
        guard.is_kept = result.is_ok();
        result
    }

    fn record_added_key(&mut self, key: NodeKey) {
        if let Some(record) = self.open_transactions.last_mut() {
            record.record_added_key(key);
        }
    }

    fn record_wire_edit(&mut self, wire: Wire, was_there: bool) {
        if let Some(record) = self.open_transactions.last_mut() {
            record.record_wire_edit(wire, was_there);
        }
    }

    /// Ends the innermost transaction and keeps its edits.
    fn keep_transaction(&mut self) {
        let Some(mut record) = self.open_transactions.pop() else {
            return;
        };
        match self.open_transactions.last_mut() {
            Some(outer) => outer.append(record),
            None => {
                let added_node_errors = std::mem::take(&mut record.added_node_errors);
                // First, so that a node that replaces another is served after the other is not.
                record.discard();
                for node_errors in added_node_errors {
                    self.work_sender.add_error_receiver(node_errors);
                }
            }
        }
    }

    /// Ends the innermost transaction and undoes its edits.
    fn undo_transaction(&mut self) {
        let Some(TransactionRecord {
            keys_before,
            wires_before,
            removed_work_count,
            was_edited,
            added_node_errors,
        }) = self.open_transactions.pop()
        else {
            return;
        };
        // Every removal comes before every return, so that the wires never close a loop on the way.
        for (&wire, &was_there) in &wires_before {
            if !was_there && self.topology.contains_wire(wire) {
                // It is there, so its ports are.
                let _ = self.topology.disconnect(wire);
            }
        }
        let mut added_nodes = Vec::new();
        for &key in keys_before.keys() {
            let Some(declaration) = self.topology.declaration(key).cloned() else {
                continue;
            };
            // It is there.
            let _ = self.topology.remove(key);
            if let (Some(entry), Some(work_and_readiness)) =
                (self.nodes.remove(key), self.work_and_readiness.remove(&key))
            {
                added_nodes.push(RemovedNode {
                    declaration,
                    entry,
                    work_and_readiness,
                });
            }
        }
        let mut restored_work_ids = Vec::new();
        for (key, before) in keys_before {
            // Each key is free: whatever had it was just removed.
            match before {
                Some(RemovedEntry::Output(map)) => {
                    let _ = self.topology.add_output(key, map);
                }
                Some(RemovedEntry::Node(node)) => {
                    let _ = self.topology.add_node(key, node.declaration);
                    self.nodes.restore(key, node.entry);
                    restored_work_ids.extend(node.work_and_readiness.queued_work_id);
                    self.work_and_readiness.insert(key, node.work_and_readiness);
                }
                None => {}
            }
        }
        for (wire, was_there) in wires_before {
            if was_there && !self.topology.contains_wire(wire) {
                // The wires are some of those at the start, so none is refused.
                let _ = self.topology.connect(wire);
            }
        }
        self.removed_work_ids.truncate(removed_work_count);
        self.edited = was_edited;
        for work_id in restored_work_ids {
            self.work_sender.ask_again(work_id);
        }
        // Last, since it runs code of the app.
        drop(added_node_errors);
        for node in added_nodes {
            node.discard();
        }
    }

    /// Frees the memory that the renderer has finished with.
    ///
    /// The renderer never frees. It gives back what it replaced, and this call frees it: removed
    /// processors, delay buffers that nothing reads, old values that nodes read through
    /// [`PrepareContext::reader`], and spare memory. It sends nothing and waits for nothing.
    ///
    /// Call it now and then, for example once per screen frame. Until you do, the memory stays
    /// taken. An old value of a reader also stays until the next publish.
    ///
    /// # Panics
    ///
    /// Panics if dropping an old value panics, after every value has been handled. The delay
    /// buffers and memory then wait for the next call.
    ///
    /// # Examples
    ///
    /// A node can read a table that you replace while it plays, through an `arc_lend::Reader`. Its
    /// old tables are freed here:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use arc_lend::{Publisher, Reader};
    /// use tutti_graph::{
    ///     AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
    ///     PrepareError, Processor, Samples, Wire,
    /// };
    ///
    /// /// Writes the first value of a shared table on every sample.
    /// struct Level(Arc<Publisher<Vec<f32>>>);
    ///
    /// struct LevelProcessor {
    ///     out: AudioOutput,
    ///     table: Reader<Vec<f32>>,
    /// }
    ///
    /// impl Node<f32> for Level {
    ///     fn prepare(
    ///         &mut self,
    ///         cx: &mut PrepareContext<'_>,
    ///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    ///         let mut declaration = Declaration::new();
    ///         let out = declaration.audio_output(ChannelMap::MONO);
    ///         let table = cx.reader(&self.0);
    ///         Ok((declaration, Box::new(LevelProcessor { out, table })))
    ///     }
    /// }
    ///
    /// impl Processor<f32> for LevelProcessor {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let level = self.table.lend().first().copied().unwrap_or(0.0);
    ///         io.audio_output(self.out).plane_mut(0).fill(level);
    ///     }
    /// }
    ///
    /// let table = Arc::new(Publisher::new(vec![0.5]));
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// let node = NodeKey::new(1);
    /// let [out] = graph.add(node, Level(Arc::clone(&table)))?.audio_outputs().indices()?;
    /// let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// graph.connect(Wire::audio(Port::new(node, out), speaker))?;
    /// graph.commit()?;
    ///
    /// let mut heard = Vec::new();
    /// renderer.render(Samples::new(16), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    /// assert_eq!(heard, [0.5; 16]);
    ///
    /// // No commit is needed: the node reads the new table at its next block.
    /// table.publish(vec![0.25]);
    /// heard.clear();
    /// renderer.render(Samples::new(16), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    /// assert_eq!(heard, [0.25; 16]);
    /// graph.reclaim(); // Frees the table of 0.5.
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn reclaim(&mut self) {
        self.discard_prepared();
        self.free_discarded();
        // In this order. The instances the renderer replaced are freed first; the last one to run
        // a removed node drops its processor, and with it the processor's readers. Then each cell
        // a node named is reclaimed, so a value only such a reader kept goes in this call, and a
        // cell whose every handle is dropped is forgotten. Then the delay lines nothing reads,
        // then the arenas nothing points into.
        self.renderer_link.take_back(&mut self.store);
        self.renderer_link.record_adoption();
        self.renderer_link.forget_taken_send();
        // After the take-back, which drops the readers of the processors it frees. What a cell
        // still keeps is its readers' business, so the count is not read.
        let _ = self
            .cells
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .tick();
        self.store.reclaim();
    }

    /// Returns the commit the renderer is playing, and the first frame it played. Before the
    /// renderer took one, both are zero.
    ///
    /// A commit is running once `running().generation` has reached its ticket, which
    /// [`is_running`](Self::is_running) asks in short. Nothing that a commit changes is heard
    /// before `since`.
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
    ///
    /// let mut parts = Graph::<f32>::builder().workers(0).build()?;
    /// parts.graph.add_output(NodeKey::new(0), ChannelMap::MONO)?;
    /// let ticket = parts.graph.commit()?.generation;
    /// assert!(!parts.graph.running().generation.has_reached(ticket));
    ///
    /// parts.renderer.render(Samples::new(64), |_, _, _| {});
    /// parts.renderer.render(Samples::new(64), |_, _, _| {});
    /// let running = parts.graph.running();
    /// assert_eq!((running.generation, running.since.get()), (ticket, 0));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn running(&self) -> Running {
        self.renderer_link.metrics().running()
    }

    /// Returns a reader of [`running`](Self::running) that does not borrow the graph.
    ///
    /// Give it to what follows the graph's commits while the graph is borrowed, such as
    /// `TransportPublisher::with_graph` of `tutti-graph-transport`, whose commit closure
    /// borrows the graph.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    /// let running = graph.running_reader();
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    /// let ticket = graph.commit()?.generation;
    /// assert!(!running.get().generation.has_reached(ticket));
    ///
    /// renderer.render(Samples::new(64), |_, _, _| {});
    /// assert_eq!(running.get().generation, ticket);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn running_reader(&self) -> RunningReader {
        self.renderer_link.metrics().running_reader()
    }

    /// Has `notifier` notified when the renderer takes a commit, and when what
    /// [`is_ready`](Self::is_ready) answers may have changed, so that an app can wait for either
    /// instead of polling. Each call adds one, so call it once for each who waits, not at each
    /// wait. A notifier is forgotten once it is [closed](Notifier::is_closed).
    ///
    /// The audio thread is one that notifies it. It may be notified often and with nothing changed,
    /// such as after each step of a node that streams, so look at what you wait for and wait again.
    ///
    /// The renderer tells of the commits made after this call. A thread that serves the
    /// [`WorkQueue`](crate::WorkQueue) tells of what the work of a node did, or that it is gone,
    /// and passes on what a node without work [notified](crate::Readiness). Serve it, also in a
    /// graph where no node has work. No notification says what it is of, so look at
    /// [`running`](Self::running) or `is_ready`.
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Notifiers, Samples};
    ///
    /// let mut parts = Graph::<f32>::builder().workers(0).build()?;
    /// let (notifiers, mut tick) = Notifiers::new();
    /// let (notifier, mut listener) = notifiers.notifier();
    /// parts.graph.add_change_notifier(notifier);
    /// parts.graph.add_output(NodeKey::new(0), ChannelMap::MONO)?;
    /// let ticket = parts.graph.commit()?.generation;
    /// parts.renderer.render(Samples::new(64), |_, _, _| {});
    ///
    /// // Await `listener.notified()` while another thread runs the tick.
    /// # let _ = (&mut tick, &mut listener);
    /// assert!(parts.graph.running().generation.has_reached(ticket));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_change_notifier(&mut self, notifier: Notifier) {
        self.work_sender.add_change_notifier(notifier);
    }

    /// Returns whether every node has what it needs to start.
    ///
    /// Each node answers for itself with its [`Readiness`]; one without answers yes, and so does
    /// one whose work is gone, since waiting would not help it. A node that follows a transport
    /// answers for where that one is going, so ask after you move a song and before you start
    /// it, so that no node starts late. [`add_change_notifier`](Self::add_change_notifier) says
    /// when to ask again.
    ///
    /// `true` means that waiting longer changes nothing, and `false` can last for as long as
    /// nothing renders: see [`Readiness::is_ready`].
    ///
    /// A queue that is dropped or closed drops all work, so every node that had work then reads
    /// ready, and one that needed its work is silent. A node without work still answers for
    /// itself, and nobody is notified any more. Keep the [`WorkQueue`](crate::WorkQueue) and
    /// serve it.
    ///
    /// ```
    /// use tutti_graph::Graph;
    ///
    /// let graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// assert!(graph.is_ready()); // No node has anything to wait for.
    /// # Ok::<(), tutti_graph::GraphBuildError>(())
    /// ```
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.work_and_readiness.values().all(|work_and_readiness| {
            work_and_readiness.is_work_finished.load(Ordering::Acquire)
                || work_and_readiness
                    .readiness
                    .as_ref()
                    .is_none_or(|readiness| readiness.is_ready())
        })
    }

    /// Returns `true` once the renderer plays the commit that gave `generation`, or a later one.
    ///
    /// See [`commit`](Self::commit) for an example.
    #[must_use]
    pub fn is_running(&self, generation: Generation) -> bool {
        self.running().generation.has_reached(generation)
    }

    /// Returns the latency of the last commit: how many frames late every output comes out.
    ///
    /// The graph delays each output to match the one with the longest latency. The figure applies
    /// once that commit [is running](Self::is_running).
    #[must_use]
    pub fn output_latency(&self) -> Alignment {
        self.renderer_link.sent_alignment()
    }

    /// Returns the nodes and wires, including edits that are not committed yet.
    #[must_use]
    pub fn topology(&self) -> &Topology {
        &self.topology
    }

    /// Returns the sample rate, block size and mode that every node was prepared for.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        self.renderer_link.config()
    }

    /// Returns the measurements of the node `key`, or `None` if there is no such node.
    ///
    /// # Examples
    ///
    /// Outputs are not nodes, so they have none:
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey};
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    /// assert!(graph.node_metrics(NodeKey::new(1)).is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn node_metrics(&self, key: NodeKey) -> Option<&NodeMetrics> {
        self.nodes.metrics(key)
    }

    /// Returns the renderer's measurements, such as the frames rendered.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        self.renderer_link.metrics()
    }

    /// Returns the graph's memory: its size, what is in use and its limit.
    #[must_use]
    pub const fn memory(&self) -> &Memory {
        self.store.memory()
    }

    /// Returns how many worker threads the system refused real-time priority.
    ///
    /// Such a worker still runs, but may be interrupted more. Only workers that the graph started
    /// are counted.
    #[must_use]
    pub fn workers_without_priority(&self) -> usize {
        self.workers.without_priority()
    }
}

/// The error of [`Graph::add`], which gives the node back.
///
/// The error is `Send` but not `Sync`, because the node is. So `?` does not turn it into a
/// `Box<dyn Error + Send + Sync>`; take the node back with [`into_node`](Self::into_node) first, or
/// keep the error on the thread that made it.
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum AddError<F: Float> {
    /// The node's `prepare` failed, panicked ([`PrepareError::Panicked`]) or declared ports that
    /// fail the check.
    #[error("the node could not be prepared")]
    Prepare(#[source] PrepareError, Box<dyn Node<F>>),
    /// The graph refused the node's key.
    #[error("the node could not be added")]
    Edit(#[source] EditError, Box<dyn Node<F>>),
}

impl<F: Float> AddError<F> {
    /// Returns the node, to fix or to add under another key.
    ///
    /// See [`Graph::add`] for an example.
    #[must_use]
    pub fn into_node(self) -> Box<dyn Node<F>> {
        match self {
            Self::Prepare(_, node) | Self::Edit(_, node) => node,
        }
    }
}

impl<F: Float> core::fmt::Debug for AddError<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Prepare(error, _) => f
                .debug_tuple("Prepare")
                .field(error)
                .finish_non_exhaustive(),
            Self::Edit(error, _) => f.debug_tuple("Edit").field(error).finish_non_exhaustive(),
        }
    }
}

/// A commit that is built and not sent, from [`Graph::prepare_commit`].
///
/// It borrows the graph. Dropped unsent, it sends nothing, and the edits wait for the next commit.
#[must_use = "nothing is sent until `send`"]
pub struct PreparedCommit<'a, F: Float> {
    graph: &'a mut Graph<F>,
    /// The nodes whose work the send hands to the queue.
    new_works: Vec<NodeKey>,
    is_discarded_on_drop: bool,
}

impl<F: Float> PreparedCommit<'_, F> {
    /// Returns what [`Graph::output_latency`] returns once this is sent.
    ///
    /// ```
    /// use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
    ///
    /// let mut graph = Graph::<f32>::builder().workers(0).build()?.graph;
    /// graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
    /// let prepared = graph.prepare_commit()?;
    /// assert_eq!(prepared.output_latency().get(), Samples::ZERO);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn output_latency(&self) -> Alignment {
        self.graph.prepared.as_ref().map_or_else(
            || self.graph.renderer_link.sent_alignment(),
            |built| built.sent_plan.alignment(),
        )
    }

    /// Hands the commit to the renderer, and returns a ticket for it, as
    /// [`Graph::commit`] does.
    ///
    /// It runs no code of the app, drops no processor, never waits for the renderer to render, and
    /// takes a time that does not grow with the graph, only with the number of nodes added or
    /// removed that have [background work](BackgroundWork). What it displaces, such as a replaced
    /// commit and the processors only that one had, is kept until [`Graph::reclaim`] or the next
    /// [`Graph::prepare_commit`] frees it. So is the work of a new node if the
    /// [`WorkQueue`](crate::WorkQueue) is closed. It allocates a little, so do not call it on the audio
    /// thread.
    ///
    /// # Errors
    ///
    /// Nothing is sent, and the edits wait.
    ///
    /// - [`SendError::Overtaken`] if the commit was built to replace one the renderer had not
    ///   taken, and the renderer has taken it since. Prepare again. The next one follows what was
    ///   taken, so it is not overtaken.
    /// - [`SendError::Disconnected`] if the renderer is dropped.
    ///
    /// See [`Graph::prepare_commit`] for an example.
    pub fn send(mut self) -> Result<Commit, SendError> {
        // What is not sent is left for a call that may take its time.
        self.is_discarded_on_drop = false;
        let new_works = std::mem::take(&mut self.new_works);
        self.graph.send_prepared(&new_works)
    }
}

impl<F: Float> Drop for PreparedCommit<'_, F> {
    fn drop(&mut self) {
        if self.is_discarded_on_drop {
            self.graph.discard_prepared();
        }
    }
}

impl<F: Float> core::fmt::Debug for PreparedCommit<'_, F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreparedCommit").finish_non_exhaustive()
    }
}

/// The error of [`PreparedCommit::send`]: nothing was sent, and your edits wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SendError {
    /// The renderer took the commit that this one was built to replace. Prepare again.
    #[error("the renderer took the commit that this one was to replace")]
    Overtaken,
    /// The renderer is dropped, so nothing can play the graph.
    #[error("the renderer is dropped")]
    Disconnected,
}

/// The error of [`Graph::commit`]: nothing was sent, and your edits wait.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CommitError {
    /// A [transaction](Graph::transaction) is open. Commit after it.
    #[error("a transaction is open")]
    InTransaction,
    /// The renderer is dropped, so nothing can play the graph.
    #[error("the renderer is dropped")]
    Disconnected,
    /// The graph could not be turned into a plan of work.
    #[error(transparent)]
    Compile(#[from] CompileError),
    /// The new version did not fit in memory. Past the memory limit, this is `Alloc(NoRoom)`.
    #[error(transparent)]
    Build(#[from] BuildError),
}

/// The error for a node with no main port of `port_kind`.
const fn no_main_port(node: NodeKey, port_kind: PortKind) -> EditError {
    EditError::NoMainPort { node, port_kind }
}
