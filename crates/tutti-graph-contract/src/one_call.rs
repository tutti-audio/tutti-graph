//! [`check_node`]: every check that applies to a node, in one call.

use crate::check::{Change, Gap};
use crate::failure::{Check, Failure, run_noting};
use crate::latency::LatencyBy;
use crate::release::Release;
use crate::render::{Calls, render};
use crate::script::{Instance, Shape, sound_between_silences};
use crate::{rules, sink};
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Declaration, RenderConfig};
use tutti_units::{Frame, Samples};

/// Where [`check_node`] adds the node for the check of a node that joins later: a second in.
const JOINS_AT: Frame = Frame::new(48_000);

/// The frames of the blocks of the checks of skipping, and the silences tried in blocks, each
/// longer than the last, for a node with a longer tail.
const BLOCK: usize = 64;
const SILENCES: [usize; 3] = [320, 1_280, 5_120];

/// The wires and the node are removed after this many blocks of the check of a removed node.
const BLOCKS_BEFORE_REMOVAL: usize = 2;

type Make<F> = Rc<RefCell<dyn FnMut() -> Instance<F>>>;
type MakeWithChanges = Rc<RefCell<dyn FnMut() -> (Instance<f32>, Vec<Change>)>>;

/// A check of a node, being set up by [`check_node`].
///
/// # Examples
///
/// See [`check_node`].
#[must_use = "nothing is checked until `run`"]
pub struct NodeCheck {
    shape: Shape,
    latency: LatencyBy,
    make: Make<f32>,
    wide: Option<(f64, Option<Samples>, Make<f64>)>,
    changes: Option<(f64, MakeWithChanges)>,
    release: Option<Release>,
    config: RenderConfig,
    left_out: Vec<(Check, &'static str)>,
}

/// Which checks [`NodeCheck::run`] ran, and which it did not.
///
/// # Examples
///
/// See [`check_node`].
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The checks that ran and passed.
    pub ran: Vec<Check>,
    /// The checks of a rule that says nothing about this node, such as the event rate of a node
    /// with no event output.
    pub not_applicable: Vec<Check>,
    /// The checks that need something the call was not given, such as the check of waking with
    /// no changes. A test of a node that should have none asserts this is empty.
    pub not_given: Vec<Check>,
    /// The checks [`leave_out`](NodeCheck::leave_out) named, with the reason.
    pub left_out: Vec<(Check, &'static str)>,
    /// The checks in which an event input got the crate's notes, not events of the caller's.
    pub with_crate_events: Vec<Check>,
}

/// Returns a check of the node `make` builds, which [`run`](NodeCheck::run) carries out.
///
/// `make` builds a fresh node each time, with what a check feeds it (an [`Instance`]). `shape`
/// says which audio inputs carry sound and which are control inputs, and `latency` how the delay
/// of the node can be read; a declaration says neither.
///
/// As it stands the call checks the node at `f32` with the default [`RenderConfig`]. The builder
/// adds what only the caller knows: the node at `f64` ([`agrees_with_f64`]), the changes that
/// must wake it ([`changes`]) and what it sends when removed ([`releases`]).
///
/// The test binary installs [`Counting`](crate::Counting) as its global allocator.
///
/// [`agrees_with_f64`]: NodeCheck::agrees_with_f64
/// [`changes`]: NodeCheck::changes
/// [`releases`]: NodeCheck::releases
///
/// # Examples
///
/// A gain:
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Counting, Instance, LatencyBy, Shape, check_node};
///
/// #[global_allocator]
/// static ALLOCATOR: Counting = Counting;
///
/// # fn main() -> Result<(), tutti_graph_contract::Failure> {
/// let shape = Shape { signals: 1, controls: 0 };
/// check_node(shape, LatencyBy::Onset, || Instance::new(Gain(0.5))).run()?;
/// # Ok(())
/// # }
/// ```
///
/// A gate with a knob and an event input. It is given no events here, so the crate plays it
/// notes, and the report says in which checks:
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use std::sync::atomic::Ordering;
/// use tutti_graph_contract::{
///     Change, Check, Counting, Instance, LatencyBy, Shape, check_node,
/// };
///
/// #[global_allocator]
/// static ALLOCATOR: Counting = Counting;
///
/// # fn main() -> Result<(), tutti_graph_contract::Failure> {
/// let shape = Shape { signals: 1, controls: 0 };
/// let gate = || Instance::new(Gate::new().0);
/// let report = check_node(shape, LatencyBy::NotRead("shut until a note"), gate)
///     .changes(0.0, || {
///         let (gate, level) = Gate::new();
///         let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
///         (Instance::new(gate), vec![Change::new("level", turn)])
///     })
///     .run()?;
/// assert!(report.ran.contains(&Check::Idle) && report.ran.contains(&Check::Wakes));
/// assert!(report.with_crate_events.contains(&Check::Idle));
/// assert_eq!(report.not_given, [Check::F32AndF64]);
/// # Ok(())
/// # }
/// ```
pub fn check_node(
    shape: Shape,
    latency: LatencyBy,
    make: impl FnMut() -> Instance<f32> + 'static,
) -> NodeCheck {
    NodeCheck {
        shape,
        latency,
        make: Rc::new(RefCell::new(make)),
        wide: None,
        changes: None,
        release: None,
        config: RenderConfig::default(),
        left_out: Vec::new(),
    }
}

impl NodeCheck {
    /// Adds the check that the `f32` and the `f64` node agree to within `bound`, the largest
    /// difference of two samples.
    ///
    /// For a node built at both widths; see
    /// [`f32_agrees_with_f64`](crate::f32_agrees_with_f64), also for `horizon`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// # use tutti_graph_contract::{Instance, LatencyBy, Shape, check_node};
    /// # fn both(wide: impl FnMut() -> Instance<f64> + 'static) {
    /// # let shape = Shape { signals: 1, controls: 0 };
    /// let gain = || Instance::new(Gain(0.5));
    /// let check = check_node(shape, LatencyBy::Onset, gain).agrees_with_f64(1e-6, None, wide);
    /// # let _ = check.run();
    /// # }
    /// ```
    pub fn agrees_with_f64(
        mut self,
        bound: f64,
        horizon: Option<Samples>,
        make: impl FnMut() -> Instance<f64> + 'static,
    ) -> Self {
        self.wide = Some((bound, horizon, Rc::new(RefCell::new(make))));
        self
    }

    /// Adds the check that each change wakes a skipped node, to within `bound` of a node never
    /// skipped, the largest difference of two samples.
    ///
    /// `make` gives a fresh node and a [`Change`] for each of its knobs and settings, those of
    /// its control inputs included.
    ///
    /// # Examples
    ///
    /// See [`check_node`].
    pub fn changes(
        mut self,
        bound: f64,
        make: impl FnMut() -> (Instance<f32>, Vec<Change>) + 'static,
    ) -> Self {
        self.changes = Some((bound, Rc::new(RefCell::new(make))));
        self
    }

    /// Says what the node, and a removed wire of it, get at last, and adds the check of it.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::{Check, Instance, LatencyBy, Release, Shape, check_node};
    /// # use tutti_graph_contract::Counting;
    /// # #[global_allocator]
    /// # static ALLOCATOR: Counting = Counting;
    /// # fn main() -> Result<(), tutti_graph_contract::Failure> {
    /// let shape = Shape { signals: 1, controls: 0 };
    /// let report = check_node(shape, LatencyBy::Onset, || Instance::new(Gain(0.5)))
    ///     .releases(Release::Nothing("a gain sends nothing"))
    ///     .run()?;
    /// assert!(report.ran.contains(&Check::Release));
    /// # Ok(())
    /// # }
    /// ```
    pub fn releases(mut self, release: Release) -> Self {
        self.release = Some(release);
        self
    }

    /// Checks the node for `config` in place of the default one.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_contract::{Instance, LatencyBy, Shape, check_node};
    /// use tutti_graph_node::{RenderConfig, RenderMode};
    /// use tutti_units::{SampleRate, Samples};
    /// # use tutti_graph_contract::Counting;
    /// # #[global_allocator]
    /// # static ALLOCATOR: Counting = Counting;
    /// # fn main() -> Result<(), tutti_graph_contract::Failure> {
    /// let block = MaxBlock::new(Samples::new(128)).expect("a block length");
    /// let config = RenderConfig::new(SampleRate::HZ_96000, block, RenderMode::Realtime);
    /// let shape = Shape { signals: 1, controls: 0 };
    /// check_node(shape, LatencyBy::Onset, || Instance::new(Gain(0.5))).config(config).run()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn config(mut self, config: RenderConfig) -> Self {
        self.config = config;
        self
    }

    /// Leaves `check` out, for `reason`, which the report keeps.
    ///
    /// For a rule the node breaks by design, such as a generator whose phase starts when it is
    /// added, which [`Check::FirstCall`] would refuse.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::{Check, Instance, LatencyBy, Shape, check_node};
    /// # use tutti_graph_contract::Counting;
    /// # #[global_allocator]
    /// # static ALLOCATOR: Counting = Counting;
    /// # fn main() -> Result<(), tutti_graph_contract::Failure> {
    /// let shape = Shape { signals: 1, controls: 0 };
    /// let report = check_node(shape, LatencyBy::Onset, || Instance::new(Gain(0.5)))
    ///     .leave_out(Check::FirstCall, "its phase starts when it is added")
    ///     .run()?;
    /// assert_eq!(report.left_out, [(Check::FirstCall, "its phase starts when it is added")]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn leave_out(mut self, check: Check, reason: &'static str) -> Self {
        self.left_out.push((check, reason));
        self
    }

    /// Runs the checks and says which ran.
    ///
    /// # Errors
    ///
    /// The first failure: [`Failure::Broke`] when the node breaks a rule,
    /// [`Failure::NothingExercised`] when a check had nothing to compare, and
    /// [`Failure::AllocatorNotInstalled`].
    ///
    /// # Examples
    ///
    /// See [`check_node`] for an example.
    pub fn run(self) -> Result<Report, Failure> {
        let ports = self.ports()?;
        let mut report = Report::default();
        for check in [
            Check::Outputs,
            Check::Allocation,
            Check::NonFinite,
            Check::Latency,
            Check::SilentControl,
            Check::Cut,
            Check::FirstCall,
            Check::Idle,
            Check::Wakes,
            Check::F32AndF64,
            Check::EventRate,
            Check::Release,
        ] {
            if let Some(&(_, reason)) = self.left_out.iter().find(|(out, _)| *out == check) {
                report.left_out.push((check, reason));
                continue;
            }
            match self.applies(check, &ports) {
                Applies::No => report.not_applicable.push(check),
                Applies::NotGiven => report.not_given.push(check),
                Applies::Yes => {
                    // The rules start their own notes of what they gave; this one reads them.
                    let (result, from_crate) = run_noting(check, || self.check(check, &ports));
                    let ran = result??;
                    if ran {
                        report.ran.push(check);
                    } else {
                        report.not_applicable.push(check);
                    }
                    if from_crate {
                        report.with_crate_events.push(check);
                    }
                }
            }
        }
        Ok(report)
    }

    fn ports(&self) -> Result<Ports, Failure> {
        let mut instance = (self.make.borrow_mut())();
        let rig = NodeRig::<f32>::prepare(&mut instance.node, self.config).map_err(|error| {
            Failure::Broke {
                check: Check::Outputs,
                what: format!("the node does not prepare: {error}"),
            }
        })?;
        let declared: &Declaration = rig.declaration();
        let audio_out =
            !declared.audio_outputs().is_empty() || !declared.audio_in_places().is_empty();
        let events_out =
            !declared.event_outputs().is_empty() || !declared.event_in_places().is_empty();
        Ok(Ports {
            audio_in: !declared.audio_inputs().is_empty() || !declared.audio_in_places().is_empty(),
            audio_out,
            events_out,
            is_sink: instance.readings.is_some(),
            has_final_call: declared.final_call().is_some(),
        })
    }

    fn applies(&self, check: Check, ports: &Ports) -> Applies {
        let gives = ports.audio_out || ports.events_out;
        let applies = |yes: bool| if yes { Applies::Yes } else { Applies::No };
        match check {
            Check::Outputs => applies(ports.audio_out),
            Check::NonFinite => applies(ports.audio_in && (ports.audio_out || ports.is_sink)),
            Check::Latency => applies(
                ports.audio_out
                    && self.shape.signals > 0
                    && !matches!(self.latency, LatencyBy::NotRead(_)),
            ),
            Check::SilentControl => applies(self.shape.controls > 0 && gives),
            Check::FirstCall => applies(gives),
            Check::Cut | Check::Idle if gives || ports.is_sink => Applies::Yes,
            // A node with no output and no readings: a sink that was not said to be one.
            Check::Cut | Check::Idle => Applies::NotGiven,
            Check::Wakes if self.changes.is_some() => Applies::Yes,
            Check::F32AndF64 if self.wide.is_some() => Applies::Yes,
            Check::Wakes | Check::F32AndF64 => Applies::NotGiven,
            Check::EventRate => applies(ports.events_out),
            Check::Release if self.release.is_some() => Applies::Yes,
            Check::Release if ports.has_final_call => Applies::NotGiven,
            Check::Release => Applies::No,
            Check::Allocation => Applies::Yes,
        }
    }

    /// Runs `check`. `false` says it turned out not to apply.
    fn check(&self, check: Check, ports: &Ports) -> Result<bool, Failure> {
        let (shape, config) = (self.shape, self.config);
        let make = || {
            let make = Rc::clone(&self.make);
            move || (make.borrow_mut())()
        };
        match check {
            Check::Outputs => rules::writes_every_output_sample(make(), shape, config)?,
            Check::Allocation => rules::process_does_not_allocate(make(), shape, config)?,
            Check::NonFinite => rules::non_finite_input_does_not_latch(make(), shape, config)?,
            Check::Latency => rules::latency_is_as_declared(make(), shape, config, self.latency)?,
            Check::SilentControl => rules::silent_control_equals_knob(make(), shape, config)?,
            Check::Cut => rules::output_does_not_depend_on_the_cut(make(), shape, config)?,
            Check::FirstCall => {
                rules::first_call_equals_silence_before(make(), shape, config, JOINS_AT)?;
            }
            Check::Idle => return self.idle(ports),
            Check::Wakes => self.wakes()?,
            Check::F32AndF64 => {
                if let Some((bound, horizon, wide)) = &self.wide {
                    let wide = Rc::clone(wide);
                    let wide = move || (wide.borrow_mut())();
                    rules::f32_agrees_with_f64(make(), wide, shape, config, *horizon, *bound)?;
                }
            }
            Check::EventRate => rules::events_stay_within_the_declared_rate(make(), shape, config)?,
            Check::Release => {
                if let Some(release) = &self.release {
                    let mut make = make();
                    let make = RefCell::new(&mut make);
                    rules::removal_ends_what_it_started(
                        || (make.borrow_mut())().node,
                        release,
                        BLOCKS_BEFORE_REMOVAL,
                    )?;
                }
            }
        }
        Ok(true)
    }

    /// Idle, over a silence long enough for the node to be skipped. A node that never reports
    /// idle has no report to be honest about.
    fn idle(&self, ports: &Ports) -> Result<bool, Failure> {
        let block = BLOCK.min(sink::largest_block(self.config));
        let mut silence = SILENCES[0];
        let mut seen = None;
        for longer in SILENCES {
            silence = longer;
            let blocks = sound_between_silences(block, silence);
            let instance = (self.make.borrow_mut())();
            let heard = render(instance, self.shape, self.config, &blocks, Calls::AsAGraph)?;
            seen = Some((heard.reported, heard.skipped));
            if heard.skipped > 0 {
                break;
            }
        }
        let Some((reported, skipped)) = seen else {
            return Ok(false);
        };
        if reported == 0 && skipped == 0 {
            return Ok(false);
        }
        if skipped == 0 && !ports.is_sink {
            return Err(Failure::NothingExercised {
                check: Check::Idle,
                what: format!(
                    "the node reports idle and no block of {silence} of silence is skipped"
                ),
            });
        }
        let make = Rc::clone(&self.make);
        let blocks = sound_between_silences(block, silence);
        rules::idle_is_honest(
            move || (make.borrow_mut())(),
            self.shape,
            self.config,
            &blocks,
        )?;
        Ok(true)
    }

    /// Waking, over a gap long enough for the node to be skipped.
    fn wakes(&self) -> Result<(), Failure> {
        let Some((bound, make)) = &self.changes else {
            return Ok(());
        };
        let count = (make.borrow_mut())().1.len();
        // Those of the changes that are not of a control input.
        let settings = count.saturating_sub(self.shape.controls);
        let mut result = Ok(());
        for silence in SILENCES {
            let make = Rc::clone(make);
            result = rules::every_change_wakes(
                move || (make.borrow_mut())(),
                self.shape,
                settings,
                self.config,
                Gap::new(silence),
                *bound,
            );
            if !matches!(result, Err(Failure::NothingExercised { .. })) {
                break;
            }
        }
        result
    }
}

impl fmt::Debug for NodeCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeCheck")
            .field("shape", &self.shape)
            .field("latency", &self.latency)
            .field("left_out", &self.left_out)
            .finish_non_exhaustive()
    }
}

/// What the declaration and the instance say of which checks apply.
struct Ports {
    audio_in: bool,
    audio_out: bool,
    events_out: bool,
    is_sink: bool,
    has_final_call: bool,
}

enum Applies {
    Yes,
    No,
    NotGiven,
}
