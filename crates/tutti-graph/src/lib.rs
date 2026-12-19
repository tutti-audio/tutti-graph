#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod builder;
mod graph;
mod lifetime;
mod priority;

pub use builder::{GraphBuildError, GraphBuilder, GraphParts};
pub use graph::{AddError, CommitError, Graph};

// The types the graph's API, the renderer's, the drain's and a node's `Declaration` and `Io` name.
pub use tutti_buffers::{ChannelMap, Float, MaxBlock, Planes, PlanesMut};
pub use tutti_events::{Events, PushError, Timed};
pub use tutti_graph_memory::{AllocError, CapacityError, Memory};
pub use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioInputs, AudioMut, AudioOutput, AudioOutputs, AudioSink,
    AudioSource, Declaration, DeclarationBuilder, DeclarationError, EventInput, EventMut,
    EventOutput, EventSink, EventSource, EventWriter, FixedRate, Io, MAX_PORTS_PER_KIND, Node,
    OutputFrame, OutputRate, PortCountError, PortIndex, PortKind, Ports, PrepareError, Processor,
    Rate, RelativeRate, RenderConfig, RenderConfigBuilder, RenderConfigError, RenderMode,
    TooManyPorts,
};
pub use tutti_graph_plan::CompileError;
pub use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
pub use tutti_graph_render::{BuildError, LogDrain, Metrics, NodeMetrics, Renderer};
pub use tutti_graph_spec::{
    EditError, EventRates, Lifetimes, NodeKey, Port, RetiredWire, Sent, Site, Timing, Topology,
    Wire,
};
pub use tutti_rt_log::{Level, LevelFilter, Lost, Record};
pub use tutti_rt_seqlock::Generation;
pub use tutti_ump::Ump;
pub use tutti_units::{Latency, SampleRate, Samples, Seconds};

// The graph is a resource a control thread owns and others read, as an ECS world holds one.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Graph<f32>>();
    send_sync::<LogDrain>();
};
