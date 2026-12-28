# Errors

<a id="s3-3"></a>

This page answers which error a call returns and what its variants are. For example, `Graph::commit` returns a `CommitError`,
and a commit made before the last one was taken up is `InFlight`.

| Type | Returned by | Variants |
|---|---|---|
| `EditError` | the edits of `Topology` | `DuplicateNode`, `UnknownNode`, `UnknownPort` (node, port kind, position, port count), `ChannelMismatch` (both maps), `DuplicateWire`, `Cycle` |
| `VerifyError` | `Plan::verify` | V1: `EmptyTask`, `UnknownTaskHead`, `DuplicateTaskHead`, `OutputKeyMismatch`, `ValueOffsetCount`, `ValueOutsideArena`, `UnknownValue`, `UnknownOutputValue`, `MissingWriter`, `DuplicateWriter`, `UnknownNode`, `DuplicateNodeCall`, `MissingNodeCall`, `NodeCallPortCount`, `NodeCallPortSize`, `InPlaceSize`, `OutputWidth`, `OperationSize`, `UnknownLine`, `DelayPastLine`, `DuplicateDelay`, `DuplicateSum`; V2: `ReadBeforeWrite`, `DelayBeforeFeeder`, `DrainingDelayUnordered`, `InPlaceInputStillRead`, `InPlaceOnOutput`, `InPlaceOnLine`; V3: `InPlaceOffsets`, `UnorderedOverlap`; V4: `MissingDelay`, `ExtraDelay`; V5: `WrongInput`, `WrongOutput`, `WrongSumInputs`, `MissingSum`, `UnclaimedSum`, `UnclaimedCopy` |
| `ScheduleError` | `Schedule::from_offsets` | `TooManyTasks`, `TooManyEdges`, `BadOffsets`, `PriorityCount`, `TargetOutOfRange`, `SelfLoop`, `Cycle` |
| `ThreadPoolBuildError` | `ThreadPoolBuilder::build` | too many workers, or workers with no spawn handler, or a handler that fails |
| `CompileError` | `compile`, `draft` | `EventRateSaturated { node }` ([R140](../../../reference/src/requirements/event-rates.md#r140)), `TooManyValues { signal, values }`, `TooManyNodes { nodes }`, `ArenaTooLarge { signal, units }` ([R149](../../../reference/src/renderer/failure.md#r149)), `Verify(VerifyError)` |
| `BuildError` | `Instance::new` | `MissingNode(NodeKey)`, `TooLarge(Option<LayoutError>)`, `Ring(RingTooLarge)`, `Alloc(AllocError)`; nothing of the memory is taken ([R149](../../../reference/src/renderer/failure.md#r149)) |
| `IoError` | `Io::new` | `EmptyBlock`, `ShortBuffer { kind, port, len, frames }`, `Events { kind, port, error: EventsError }` ([R149](../../../reference/src/renderer/failure.md#r149)) |
| `RunError` | `NodeRig::run` | `BlockTooLong { frames, max }`, `Io(IoError)` |
| `RingTooLarge` | `RateLimiter::new`, `with_capacity` | a ring past what a `usize` counts or memory gives, with the cause |
| `ForeignAllocation` | `Arena::free`, `Memory::free`, `LineStorage::reclaim` | gives back the allocation another arena or memory made |
| `BufferTooLong` | `Allocation::into_buffer` | gives back an allocation too short for the values asked |
| `AddError<F>` | `Graph::add` | `Prepare(PrepareError, Box<dyn Node<F>>)`, `Edit(EditError, Box<dyn Node<F>>)` ([R97](../../../reference/src/graph/edits.md#r97)) |
| `CommitError` | `Graph::commit` | `InTransaction`, `InFlight`, `Disconnected`, `Compile(CompileError)`, `Build(BuildError)`; nothing is sent and the edits wait ([R102](../../../reference/src/graph/memory-limit.md#r102)) |
| `GraphBuildError` | `GraphBuilder::build` | `Pool(ThreadPoolBuildError)` |
| `DeclarationError` | `Declaration::check` | `TooManyPorts`, `UnknownRateInput`, `RepeatedRateInput` |
| `PushError<T>` | `EventWriter::push` | `PastBlock`, `OutOfOrder`, `Full`; each returns the refused event ([R80](../../../reference/src/requirements/node-contract.md#r80), [R139](../../../reference/src/requirements/event-rates.md#r139)) |

`disconnect` returns a `#[must_use] Result<bool, EditError>` (`Ok(false)`: the wire was not there); `remove` returns a
`#[must_use] Result`. The topological order, `lower` and the compiler's steps are total on a valid graph whose rates are not saturated; `draft` alone returns `CompileError::EventRateSaturated`, before it lowers.
