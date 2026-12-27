# The node interface

This chapter defines what a node tells the graph and what the graph gives it back: the declaration, the port indices, the
settings and the `Io` of each block. Read it when you write a node.

A mono gain declares its two ports like this:

```rust,ignore
let mut declaration = Declaration::new();
let input = declaration.audio_input(ChannelMap::MONO);
let output = declaration.audio_output(ChannelMap::MONO);
```

The two indices are what `process` passes to `Io` to reach its buffers.

<a id="d3"></a>**D3 Declaration.** The record `prepare` returns beside the processor, a plain mutable value: `let mut
declaration = Declaration::new()`, then `declaration.set_latency(latency)` (default none),
`declaration.audio_input(map)`, `declaration.audio_output(map)`, `declaration.event_input()`,
`declaration.event_output(rate)`, `declaration.audio_in_place(map)` and `declaration.event_in_place(added)` once per
port.

Each port call returns the index of the port it added, of the type of its kind. `rate` is a `FixedRate` or a
`RelativeRate` ([D72](delay-lines.md#d72)) and `added` is the `b` of an in-place event port
([D71](boundary-types.md#d71)).

`declaration.set_final_call(releases)` asks for a last call when the node is removed ([R150](../graph/edits.md#r150)) or
a wire out of it is ([R152](../graph/edits.md#r152)). Nothing refuses while the node fills the value in.

The graph checks it when it accepts the node (`Graph::add`; `Declaration::check`) and refuses, with
`PrepareError::Declaration` carrying a `DeclarationError`, a node with more than `MAX_PORTS_PER_KIND` ports of one kind
on one side (`TooManyPorts`), a relative rate that names an event input the node does not have (`UnknownRateInput`) and
a relative rate that names one input twice (`RepeatedRateInput`).

It states the audio ports, the count of event inputs, the rate of each event output, the latency and the releases of the
final call, and is the only copy of the node's shape. It states no tail, cost, param, smoothing, subscription or wake
request.

`declaration.labelled_audio_input(map, label)` adds an audio input with a `PortLabel`, a number the graph never reads,
by which the code that wires the node finds the input. `declaration.control_input(map, label)` adds a labelled input that
moves a setting of the node; `is_control_input(port)` reads that back.

A node's main port of a signal and side is its first in-place port of that signal; with none, its first event input or
output, its first audio output, or its first audio input that is not a control input
(`main_audio_input`, `main_audio_output`, `main_event_input`, `main_event_output`). `Graph::connect_audio` and
`Graph::connect_events` wire main ports ([edits](../graph/edits.md)).

*Test* (`tutti-graph-node`): `the_main_port_is_the_signals`, `a_control_input_is_a_labelled_input`.

<a id="d49"></a>**D49 Port index.** One of `AudioInput`, `AudioOutput`, `EventInput`, `EventOutput`, each a `u8` that is
a position in its Declaration's list for its kind.

It has no public constructor: the port calls of a Declaration, which return the index of the port they add, and
`indices` and `iter` of a Declaration's lists are its only sources.

The graph checks a Declaration when it accepts the node and refuses a kind past `MAX_PORTS_PER_KIND`, so an index
reaches a processor, and so an `Io`, only through a Declaration that passed the check; the index of a port past the
bound is returned by the call that adds it and has no checked Declaration to be used with.

It means only a position in the Declaration of the node that holds it ([R82](../requirements/node-contract.md#r82)).

<a id="d50"></a>**D50 RenderConfig.** The one record every node's `prepare` (through `PrepareContext::config`) and the
renderer read ([R83](../requirements/node-contract.md#r83)): `sample_rate`, `max_block` and `mode`, read through getters
of the same names. The `Graph` carries it; the `Topology` does not.

Its fields are private; `RenderConfig::new(sample_rate, max_block, mode)` makes one from a `MaxBlock`, a largest block
of 1 to `u32::MAX` frames, and `RenderConfig::default()` is 48 kHz, a largest block of 512 frames and `Realtime`;
`Graph::builder()` takes the same settings.

Its `max_block` is the one `μ`, read by the renderer and the `Graph` ([R100](../graph/memory-limit.md#r100)); no plan
holds it.

<a id="d10"></a>**D10 Event.** `Event = Timed<Ump>`: `offset` (`Samples`), a frame within the block, and `value`, a UMP message.

<a id="d43"></a>**D43 Block.** `tutti_buffers::Block` pairs an input and an output channel view of the same frames; `Io::audio_block`
returns one.

<a id="d48"></a>**D48 Output frame.** `Io::output_frame()`, a `tutti_units::Frame`, is the frame of the outputs at which
this block's first input frame of `n` comes out along a direct path.

With `f` the frame number at the start of the block and `A` the alignment, it is `(f + A).saturating_sub(a(n))` (a node
with no in-wire has `a = 0`; an output's frame is `f`).

A node with no outputs has the same frame; its own `λ` is not a term. A node that arrives later than `A` gets a frame
that differs from the unsaturated value only in the first `a(n) − A` frames of a render.

`OutputFrame::new(frame, alignment, arrival)` builds it, and `following(end)` adds the output frame after the last one
of the node's call in the block before, which `Io::output_follows_on` compares with this block's
([R46](../requirements/node-contract.md#r46)). Device latency past the outputs is the session's.

The node interface, as signatures:

```text
pub trait Node<F: Float>: Send {
    fn prepare(&mut self, cx: &mut PrepareContext) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>;
    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> { None }  // once, after an accepted add (D81)
    fn readiness(&self) -> Option<Box<dyn Readiness>> { None }
}
// PrepareContext: config() -> &RenderConfig; reader(&Publisher<T>) -> Reader<T>, which names the cell (R17)
pub trait Processor<F: Float>: Send {
    fn process(&mut self, io: &mut Io<'_, '_, F>);       // writes every sample of every audio output (R79)
    fn end(&mut self, io: &mut Io<'_, '_, F>) { .. }      // the last call of a removed node that asked (R150)
    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {}  // a removed wire of it (R152)
    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool { false }  // asked before a skip (D70)
    fn adopted(&mut self, generation: Generation) {}      // a new plan has it, if it asked (R158)
}
// Io: block_frames() -> Samples; output_frame() -> Frame; output_follows_on() -> bool; audio() -> (AudioInputs, AudioOutputs);
//     audio_input(AudioInput) -> Planes; audio_output(AudioOutput) -> PlanesMut;
//     audio_block(AudioInput, AudioOutput) -> Block; event_input(EventInput) -> Events<Ump>;
//     event_output(EventOutput) -> EventWriter; audio_in_place(AudioInPlace) -> PlanesMut;
//     event_in_place(EventInPlace) -> EventWriter; audio_input_is_silent(AudioInput) -> bool;
//     audio_in_place_is_silent(AudioInPlace) -> bool; silence_audio_output(AudioOutput);
//     rest_audio(AudioSource, channel, F); report_idle()
// AudioInputs: get(port), iter(), len(); AudioOutputs: get_mut(port), iter_mut(), len()
```

`PrepareError` has the node's own reason (`Failed`), `Declaration` (a `DeclarationError`), `PortCount` and `Panicked`
(the graph's mapping of a blown fuse). `Events` is the sorted read view of `tutti-buffers`.

The write view of an event output is `EventWriter`: `push(item)` returns the item with the reason (`PastBlock`,
`OutOfOrder` or `Full`; `Full` also names an event past the port's rate, [R139](../requirements/event-rates.md#r139)),
`push_at(offset, event)` is `push` of the `Timed` it makes, and `remaining()` gives the room left.
