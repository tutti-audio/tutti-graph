//! What a check gives when a node does not keep its rule.

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use tutti_ump::Ump;

/// One of the rules a node is checked against.
///
/// [`check_node`](crate::check_node) runs those that apply to a node. Each also has a function
/// of its own, named after the rule.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::Check;
///
/// assert_eq!(Check::Idle.rule(), "skipping an idle node changes nothing");
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Check {
    /// [`writes_every_output_sample`](crate::writes_every_output_sample).
    Outputs,
    /// [`process_does_not_allocate`](crate::process_does_not_allocate).
    Allocation,
    /// [`idle_is_honest`](crate::idle_is_honest).
    Idle,
    /// [`every_change_wakes`](crate::every_change_wakes).
    Wakes,
    /// [`non_finite_input_does_not_latch`](crate::non_finite_input_does_not_latch).
    NonFinite,
    /// [`latency_is_as_declared`](crate::latency_is_as_declared).
    Latency,
    /// [`output_does_not_depend_on_the_cut`](crate::output_does_not_depend_on_the_cut).
    Cut,
    /// [`first_call_equals_silence_before`](crate::first_call_equals_silence_before).
    FirstCall,
    /// [`silent_control_equals_knob`](crate::silent_control_equals_knob).
    SilentControl,
    /// [`every_control_input_is_read`](crate::every_control_input_is_read).
    ControlsRead,
    /// [`f32_agrees_with_f64`](crate::f32_agrees_with_f64).
    F32AndF64,
    /// [`removal_ends_what_it_started`](crate::removal_ends_what_it_started).
    Release,
    /// [`events_stay_within_the_declared_rate`](crate::events_stay_within_the_declared_rate).
    EventRate,
}

impl Check {
    /// Returns the rule the check is of, in a few words.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Check;
    ///
    /// assert_eq!(Check::Outputs.rule(), "every output sample is written");
    /// ```
    #[must_use]
    pub const fn rule(self) -> &'static str {
        match self {
            Self::Outputs => "every output sample is written",
            Self::Allocation => "`process` allocates and frees nothing",
            Self::Idle => "skipping an idle node changes nothing",
            Self::Wakes => "a change of a knob or setting wakes a skipped node",
            Self::NonFinite => "a NaN or an infinity in the input does not stay",
            Self::Latency => "the declared latency is the real one",
            Self::Cut => "the output does not depend on how blocks are cut",
            Self::FirstCall => "a node that joins later begins settled",
            Self::SilentControl => "a silent control input moves nothing",
            Self::ControlsRead => "every control input is read",
            Self::F32AndF64 => "the `f32` and the `f64` node agree",
            Self::Release => "a removed node ends what it started",
            Self::EventRate => "no event output exceeds its declared rate",
        }
    }

    /// Returns what a node that fails the check usually does wrong.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Check;
    ///
    /// assert!(Check::Idle.mistake().contains("still rings"));
    /// ```
    #[must_use]
    pub const fn mistake(self) -> &'static str {
        match self {
            Self::Outputs => "it skips samples, or adds to what an output holds",
            Self::Allocation => "it grows a `Vec`, or drops an owned value, on the audio thread",
            Self::Idle => "it reports idle while it still rings, or comes back wrong",
            Self::Wakes => "`wakes` misses a value the node reads, so the change is not heard",
            Self::NonFinite => "a filter or a delay line keeps the bad value",
            Self::Latency => "it states one figure and delays by another",
            Self::Cut => "it moves a control or counts time by the block, not by the frame",
            Self::FirstCall => {
                "a ramp or a gain starts at the first call. A node that begins something of its \
                 own when it joins, such as a phase, keeps the rule: leave this check out of its \
                 test and say why"
            }
            Self::SilentControl => "it reads the zeros of the input in place of its knob",
            Self::ControlsRead => "it declares a control input and never reads it",
            Self::F32AndF64 => "one of the two has another design, or too little precision",
            Self::Release => {
                "notes hang, or a receiver is left running: end them in `Processor::release` for \
                 a removed wire and in `Processor::end` for a removed node, which is called only \
                 after `Declaration::set_final_call`"
            }
            Self::EventRate => "events past the rate are refused and lost",
        }
    }
}

/// Why a check did not pass.
///
/// The [`Display`](fmt::Display) text says which rule, what a node usually does wrong to break
/// it, where the check saw it, and the events given near there.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::{Check, Failure};
///
/// let failure = Failure::Broke { check: Check::Latency, what: "frame 37".to_owned() };
/// let text = failure.to_string();
/// assert!(text.starts_with("the node breaks a rule: the declared latency is the real one."));
/// assert!(text.ends_with("frame 37"));
/// ```
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum Failure {
    /// The test binary has not installed [`Counting`](crate::Counting), so no allocation could
    /// be seen.
    AllocatorNotInstalled,
    /// The check had nothing to compare, so it could not have failed: the node never sounded or
    /// sent, was never skipped, or was given no event.
    NothingExercised {
        /// The check.
        check: Check,
        /// What was missing.
        what: String,
    },
    /// The node broke the rule.
    Broke {
        /// The check.
        check: Check,
        /// Where and how: the frame or block, the port and the two values.
        what: String,
    },
    /// The check could not run: what it was told does not fit the node, or the node did not
    /// prepare.
    Setup {
        /// The rule that was to be checked.
        check: Check,
        /// What does not fit.
        what: String,
    },
    /// The node, or a closure given to the check, panicked.
    Panicked {
        /// The rule that was being checked.
        check: Check,
        /// The panic's text and where the check was.
        what: String,
    },
    /// No check ran: each was left out, not given or not applicable, so nothing was proven.
    NothingRan,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AllocatorNotInstalled => f.write_str(
                "no allocation can be seen: the test binary needs \
                 `#[global_allocator] static ALLOCATOR: Counting = Counting;`",
            ),
            Self::NothingExercised { check, what } => write!(
                f,
                "nothing to check for the rule that {}: {what}",
                check.rule()
            ),
            Self::Setup { check, what } => write!(
                f,
                "the check of the rule that {} cannot run: {what}",
                check.rule()
            ),
            Self::Panicked { check, what } => write!(
                f,
                "a panic while checking that {}:\n{what}",
                check.rule()
            ),
            Self::NothingRan => f.write_str(
                "no check ran: each was left out, not given or not applicable, so nothing was proven",
            ),
            Self::Broke { check, what } => write!(
                f,
                "the node breaks a rule: {}. Usually {}.\n{what}",
                check.rule(),
                check.mistake()
            ),
        }
    }
}

/// The same text as [`Display`](fmt::Display), so that a test that unwraps a check, or returns
/// its failure with `?`, prints it as written.
impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Failure {}

/// What ends a check from inside it: the payload of an unwinding that [`run`] catches.
///
/// A check is a nest of loops and closures over the blocks of a script, and the first thing wrong
/// ends it. [`resume_unwind`] ends it without the panic hook, so nothing is printed, and
/// [`run`] turns the payload into the [`Failure`] the caller gets.
pub(crate) enum Stop {
    Broke(Option<u64>, String),
    Nothing(String),
    Setup(String),
    Panicked(Option<u64>, String),
}

pub(crate) fn stop(why: Stop) -> ! {
    resume_unwind(Box::new(why))
}

/// Ends the check: the node broke its rule.
macro_rules! broke {
    ($($text:tt)*) => {
        $crate::failure::stop($crate::failure::Stop::Broke(None, format!($($text)*)))
    };
}

/// Ends the check: it has nothing to compare.
macro_rules! vacuous {
    ($($text:tt)*) => {
        $crate::failure::stop($crate::failure::Stop::Nothing(format!($($text)*)))
    };
}

/// Ends the check: what it was told does not fit the node.
macro_rules! misused {
    ($($text:tt)*) => {
        $crate::failure::stop($crate::failure::Stop::Setup(format!($($text)*)))
    };
}

/// [`misused!`] unless `$holds`.
macro_rules! require_setup {
    ($holds:expr, $($text:tt)+) => {
        let holds: bool = $holds;
        if !holds {
            misused!($($text)+);
        }
    };
}

/// [`broke!`] unless `$holds`.
macro_rules! require {
    ($holds:expr, $($text:tt)+) => {
        let holds: bool = $holds;
        if !holds {
            broke!($($text)+);
        }
    };
}

/// [`vacuous!`] unless `$holds`.
macro_rules! require_that {
    ($holds:expr, $($text:tt)+) => {
        let holds: bool = $holds;
        if !holds {
            vacuous!($($text)+);
        }
    };
}

/// [`broke!`] unless the two are equal, with both values in the text.
macro_rules! require_eq {
    ($got:expr, $want:expr, $($text:tt)+) => {
        match (&$got, &$want) {
            (got, want) => {
                if got != want {
                    broke!("{}: {got:?} against {want:?}", format_args!($($text)+));
                }
            }
        }
    };
}

/// One event a check gave a node.
#[derive(Clone, Copy)]
pub(crate) struct GivenEvent {
    pub(crate) port: usize,
    pub(crate) frame: u64,
    pub(crate) packet: Ump,
}

/// What the check running on this thread gave the node.
#[derive(Default)]
struct Log {
    events: Vec<GivenEvent>,
    /// Whether any of them were the crate's own, for an input the caller gave none.
    from_crate: bool,
}

thread_local! {
    static LOG: RefCell<Log> = RefCell::default();
}

/// The events a log keeps, and those a failure names.
const KEPT: usize = 4_096;
const NAMED: usize = 8;

pub(crate) fn log_event(event: GivenEvent) {
    LOG.with_borrow_mut(|log| {
        if log.events.len() < KEPT {
            log.events.push(event);
        }
    });
}

pub(crate) fn log_events_from_crate() {
    LOG.with_borrow_mut(|log| log.from_crate = true);
}

/// The events given nearest `frame`, or the last ones given, as text to end a failure with.
fn events_near(frame: Option<u64>) -> String {
    LOG.with_borrow(|log| {
        if log.events.is_empty() {
            return String::new();
        }
        // A script is played more than once, so one event is logged once for each pass.
        let mut events = log.events.clone();
        events.sort_by_key(|event| (event.frame, event.port, event.packet.words()[0]));
        events.dedup_by_key(|event| (event.frame, event.port, event.packet.words()[0]));
        let from = match frame {
            Some(frame) => events
                .partition_point(|event| event.frame < frame)
                .saturating_sub(NAMED / 2),
            None => events.len().saturating_sub(NAMED),
        };
        let whose = if log.from_crate {
            "events the check gave (some are the crate's own, for an input given none)"
        } else {
            "events the check gave"
        };
        let mut text = format!("\n{whose}, {} in all:", events.len());
        for event in events.iter().skip(from).take(NAMED) {
            text.push_str(&format!(
                "\n  event input {}, frame {}: {:08x?}",
                event.port,
                event.frame,
                event.packet.words()
            ));
        }
        text
    })
}

/// Returns what `body` returns, or the failure it stopped with. The second value says whether
/// the crate gave the node events of its own.
pub(crate) fn run_noting<T>(check: Check, body: impl FnOnce() -> T) -> (Result<T, Failure>, bool) {
    LOG.set(Log::default());
    let result = catch_unwind(AssertUnwindSafe(body)).map_err(|payload| failure(check, payload));
    let from_crate = LOG.with_borrow(|log| log.from_crate);
    (result, from_crate)
}

pub(crate) fn run<T>(check: Check, body: impl FnOnce() -> T) -> Result<T, Failure> {
    run_noting(check, body).0
}

fn failure(check: Check, payload: Box<dyn Any + Send>) -> Failure {
    match payload.downcast::<Stop>() {
        Ok(why) => match *why {
            Stop::Broke(frame, what) => Failure::Broke {
                check,
                what: what + &events_near(frame),
            },
            Stop::Setup(what) => Failure::Setup { check, what },
            Stop::Panicked(frame, what) => Failure::Panicked {
                check,
                what: what + &events_near(frame),
            },
            Stop::Nothing(what) => Failure::NothingExercised {
                check,
                what: what + &events_near(None),
            },
        },
        // A panic of the caller's own code (a `make`, a reader of a sink) or of a call the check
        // did not expect to fail.
        Err(payload) => {
            let text = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic with no text");
            Failure::Panicked {
                check,
                what: text.to_owned() + &events_near(None),
            }
        }
    }
}
