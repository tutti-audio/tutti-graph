#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod builder;
mod floors;
mod graph;
mod priority;

pub use builder::{GraphBuildError, GraphBuilder};
pub use graph::{AddError, CommitError, Graph};

pub use tutti_buffers::{ChannelMap, Float, MaxBlock, Planes};
pub use tutti_graph_memory::{AllocError, Memory};
pub use tutti_graph_node::{
    Alignment, AudioInput, Declaration, Io, Node, PrepareError, Processor, RenderConfig, RenderMode,
};
pub use tutti_graph_plan::CompileError;
pub use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
pub use tutti_graph_render::{BuildError, LogDrain, Metrics, NodeMetrics, Renderer};
pub use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
pub use tutti_rt_seqlock::Generation;

// The graph is a resource a control thread owns and others read, as an ECS world holds one.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Graph<f32>>();
    send_sync::<LogDrain>();
};
