//! What the checks drive a node with, for a test that reads the output itself.

use crate::check::{Pass, plane_bits, through_rig};
use crate::script::{InputBlock, Instance, Port, Shape};
use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;

/// How [`render`] calls a node.
///
/// # Examples
///
/// See [`render`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Calls {
    /// Every block is called and no input is marked silent.
    EveryBlock,
    /// As a graph calls: an input of exact zeros is marked silent, the node is skipped once it
    /// has reported idle while every input is silent and no event arrives, and an output it marks
    /// silent reads as zeros.
    AsAGraph,
}

/// What [`render`] saw.
///
/// # Examples
///
/// See [`render`].
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rendered {
    /// The output samples of every block, the planes of the outputs one after the other.
    pub blocks: Vec<Vec<f64>>,
    /// The blocks the node was skipped in.
    pub skipped: usize,
    /// The audio outputs the node marked silent, summed over its calls.
    pub silenced: usize,
    /// The calls after which the node reported idle, whether it was then skipped or not.
    pub reported: usize,
}

/// Plays `blocks` into the node of `instance` and returns what it gave.
///
/// The checks drive a node this way, with the events, sounds and tweaks of the [`Instance`]. A
/// test that states a figure of its own, such as a level or a pitch, reads it from here. An
/// event input the instance gives nothing gets the crate's notes.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::{Calls, InputBlock, Instance, Shape, Source, render};
/// use tutti_graph_node::RenderConfig;
/// # use tutti_buffers::ChannelMap;
/// # use tutti_graph_node::{AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext,
/// #     PrepareError, Processor};
/// # struct Half;
/// # struct HalfProcessor(AudioInput, AudioOutput);
/// # impl Node<f32> for Half {
/// #     fn prepare(&mut self, _: &mut PrepareContext<'_>)
/// #         -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
/// #         let mut ports = Declaration::new();
/// #         let input = ports.audio_input(ChannelMap::MONO);
/// #         let out = ports.audio_output(ChannelMap::MONO);
/// #         Ok((ports, Box::new(HalfProcessor(input, out))))
/// #     }
/// # }
/// # impl Processor<f32> for HalfProcessor {
/// #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
/// #         let mut block = io.audio_block(self.0, self.1);
/// #         let (input, mut out) = block.split();
/// #         for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
/// #             *y = 0.5 * *x;
/// #         }
/// #     }
/// # }
///
/// let blocks = [InputBlock::new(4, Source::Constant(1.0), Source::Silence)];
/// let shape = Shape { signals: 1, controls: 0 };
/// let config = RenderConfig::default();
/// let heard = render(Instance::new(Half), shape, config, &blocks, Calls::EveryBlock)?;
/// assert_eq!(heard.blocks, [vec![0.5; 4]]);
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`](crate::Failure::Broke) when the node panics or its ports do not fit
/// `shape`.
pub fn render<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    blocks: &[InputBlock],
    calls: Calls,
) -> Result<Rendered, crate::Failure> {
    let pass = match calls {
        Calls::EveryBlock => Pass::UNFLAGGED,
        Calls::AsAGraph => Pass::HONOURING,
    };
    crate::failure::run(crate::Check::Outputs, || {
        let mut seen = Rendered::default();
        through_rig(
            instance,
            config,
            shape,
            blocks,
            pass,
            0,
            |_, _, rig, wiring| {
                seen.blocks.push(
                    plane_bits(rig, wiring)
                        .concat()
                        .into_iter()
                        .map(f64::from_bits)
                        .collect(),
                );
                if rig.is_skipped() {
                    seen.skipped += 1;
                } else {
                    seen.reported += usize::from(rig.has_reported_idle());
                    // An in-place port has no silent mark.
                    seen.silenced += wiring
                    .outputs
                    .iter()
                    .filter(|&&port| matches!(port, Port::Apart(port) if rig.audio_output_is_silent(port)))
                    .count();
                }
            },
        );
        seen
    })
}
