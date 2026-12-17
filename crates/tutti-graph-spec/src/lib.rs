#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod key;
mod plan;
mod program;
mod schedule;
mod slots;
mod spec;
mod verify;

pub use key::{AnyWire, AudioWire, EventWire, NodeKey, Port, Wire};
pub use plan::Plan;
pub use program::{
    Align, Audio, AudioDelayKey, Capacity, Delay, DelayId, Event, Input, Join, Kind, NodeIndex, Op,
    Process, Program, RunId, Task, ValueId, Values,
};
pub use schedule::{Schedule, ScheduleError, TaskId};
pub use slots::{Arena, Slots};
pub use spec::{CheckError, MAX_NODE_LATENCY, MapMismatch, PortRef, Spec};
pub use verify::{Check, OpAt, Stream, ValueRef, VerifiedPlan, VerifyError};
