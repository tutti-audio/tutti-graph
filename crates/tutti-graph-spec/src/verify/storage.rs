//! The third check: values that share units of an arena are never live at once.

use super::AnyValueId;
use super::order::Reach;
use super::{Dataflow, PerSignal, VerifyError, id_number};
use crate::plan::Draft;
use crate::program::{Operation, ValueId};
use crate::signal::{AudioSignal, EventSignal};
use crate::taskgraph::OperationId;

pub(super) fn check(draft: &Draft, dataflow: &Dataflow, reach: &Reach) -> Result<(), VerifyError> {
    check_signal::<AudioSignal>(draft, dataflow, &dataflow.output_values, reach)?;
    check_signal::<EventSignal>(draft, dataflow, &[], reach)
}

/// The values that live in one buffer: a value, or the input and output of in-place ports chained
/// together. The buffer is live from its first writer to its last use.
struct Occupant<K> {
    /// The value that names the buffer in errors: the first of the chain.
    head: ValueId<K>,
    /// The writer of the head.
    writer: OperationId,
    /// Every write and read of every value of the chain.
    uses: Vec<OperationId>,
    /// Whether an output reads a value of the chain after the block.
    pinned: bool,
    start: u64,
    end: u64,
}

/// Whether `earlier` is done with its units before `later` is first written.
fn freed_before<K>(reach: &Reach, earlier: &Occupant<K>, later: &Occupant<K>) -> bool {
    !earlier.pinned
        && earlier
            .uses
            .iter()
            .all(|&used| reach.before(used, later.writer))
}

/// The root of `at` in a union-find forest, halving the path on the way.
fn root(parent: &mut [usize], mut at: usize) -> usize {
    while parent[at] != at {
        parent[at] = parent[parent[at]];
        at = parent[at];
    }
    at
}

/// The values of one signal joined by the in-place ports: each joined pair is at one offset.
struct Joined {
    /// A union-find forest over the values: the chain each value is in.
    parent: Vec<usize>,
    /// Whether the value is the output of an in-place port.
    is_output: Vec<bool>,
}

impl Joined {
    /// Joins the input and output of every in-place port of every process, refusing a pair at two
    /// offsets.
    fn from_draft<K: PerSignal>(draft: &Draft) -> Result<Self, VerifyError> {
        let arena = K::arena(draft);
        let count = arena.offsets.len();
        let mut joined = Self {
            parent: (0..count).collect(),
            is_output: vec![false; count],
        };
        for (_, operation) in draft.tasks.operations() {
            let Operation::Call(process) = operation else {
                continue;
            };
            for port in crate::signal::in_place::<K>(process) {
                let (input, output) = (port.input.get() as usize, port.output.get() as usize);
                if arena.offsets[input] != arena.offsets[output] {
                    return Err(VerifyError::InPlaceOffsets {
                        input: AnyValueId::from(port.input),
                        output: AnyValueId::from(port.output),
                    });
                }
                joined.is_output[output] = true;
                let (input_root, output_root) = (
                    root(&mut joined.parent, input),
                    root(&mut joined.parent, output),
                );
                joined.parent[output_root] = input_root;
            }
        }
        Ok(joined)
    }
}

/// The buffers of one signal: the in-place ports' values joined, each joined pair at one offset.
fn occupants<K: PerSignal>(
    draft: &Draft,
    dataflow: &Dataflow,
    pinned: &[bool],
) -> Result<Vec<Occupant<K>>, VerifyError> {
    let arena = K::arena(draft);
    let access = K::access(dataflow);
    let mut joined = Joined::from_draft::<K>(draft)?;
    let mut occupant_of: Vec<Option<usize>> = vec![None; arena.offsets.len()];
    let mut occupants: Vec<Occupant<K>> = Vec::new();
    for (position, size) in K::sizes(draft).iter().enumerate() {
        let value = ValueId::new(id_number(position));
        let start = u64::from(arena.offsets[position]);
        let end = start + K::units(size);
        let slot = *occupant_of[root(&mut joined.parent, position)].get_or_insert_with(|| {
            occupants.push(Occupant {
                head: value,
                writer: access.writer_of(value),
                uses: Vec::new(),
                pinned: false,
                start,
                end,
            });
            occupants.len() - 1
        });
        let occupant = &mut occupants[slot];
        occupant.end = occupant.end.max(end);
        occupant.pinned |= pinned[position];
        occupant.uses.push(access.writer_of(value));
        occupant.uses.extend_from_slice(access.readers_of(value));
        if !joined.is_output[position] {
            occupant.head = value;
            occupant.writer = access.writer_of(value);
        }
    }
    Ok(occupants)
}

/// Every two buffers whose units overlap are ordered: one is done before the other is written. A
/// sweep by start offset compares each buffer with those still open at its start.
fn check_signal<K: PerSignal>(
    draft: &Draft,
    dataflow: &Dataflow,
    output_values: &[ValueId<K>],
    reach: &Reach,
) -> Result<(), VerifyError> {
    let mut pinned = vec![false; K::arena(draft).offsets.len()];
    for value in output_values {
        pinned[value.get() as usize] = true;
    }
    let occupants = occupants::<K>(draft, dataflow, &pinned)?;
    let mut order: Vec<usize> = (0..occupants.len()).collect();
    order.sort_unstable_by_key(|&at| (occupants[at].start, occupants[at].head));
    let mut open: Vec<usize> = Vec::new();
    for &at in &order {
        let occupant = &occupants[at];
        // A buffer of no units overlaps nothing.
        if occupant.end == occupant.start {
            continue;
        }
        open.retain(|&other| occupants[other].end > occupant.start);
        for &other in &open {
            let other = &occupants[other];
            if !freed_before(reach, other, occupant) && !freed_before(reach, occupant, other) {
                let (first, second) = if other.head < occupant.head {
                    (other.head, occupant.head)
                } else {
                    (occupant.head, other.head)
                };
                return Err(VerifyError::UnorderedOverlap {
                    first: AnyValueId::from(first),
                    second: AnyValueId::from(second),
                });
            }
        }
        open.push(at);
    }
    Ok(())
}
