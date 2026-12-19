//! Placement: offsets in the audio arena and the event arena.

use crate::reach::{Reach, successors};
use crate::strategy::{Place, PlaceInput};
use std::collections::BTreeMap;
use tutti_graph_spec::{
    AudioSignal, EventSignal, Input, Operation, SignalKind, Storage, TaskGraph, ValueLayout,
};

/// What placement needs of one value: how long it is, where its writer is, where its readers are, and whether an
/// output reads it after the last task.
struct Value {
    len: usize,
    /// The place of the writer: the task and the position in it.
    writer: (usize, usize),
    /// The places of the writer and the readers, the last position of each task once.
    uses: Vec<(usize, usize)>,
    pinned: bool,
}

/// The values of signal `K`, by id: their lengths, from `sizes`, and their places in `tasks`.
fn values_of<K: SignalKind>(tasks: &TaskGraph, lengths: &[usize], pinned: &[bool]) -> Vec<Value> {
    let mut values: Vec<Value> = lengths
        .iter()
        .zip(pinned)
        .map(|(&len, &pinned)| Value {
            len,
            writer: (usize::MAX, 0),
            uses: Vec::new(),
            pinned,
        })
        .collect();
    let touch = |value: &mut Value, task: usize, position: usize| match value
        .uses
        .iter_mut()
        .find(|(other, _)| *other == task)
    {
        Some(use_) => use_.1 = use_.1.max(position),
        None => value.uses.push((task, position)),
    };
    for (at, operation) in tasks.operations() {
        let (task, position) = (at.task.index(), at.index() as usize);
        for value in operation.writes::<K>() {
            let value = &mut values[value.get() as usize];
            value.writer = (task, position);
            touch(value, task, position);
        }
        for value in operation.reads::<K>() {
            touch(&mut values[value.get() as usize], task, position);
        }
    }
    values
}

/// The in-place chains of one signal: a union-find forest in which an in-place port's input and output
/// have one root, and which values are the output of an in-place port.
struct Chains {
    parent: Vec<usize>,
    in_place_output: Vec<bool>,
}

impl Chains {
    /// The chains of the `count` values of signal `K` in `tasks`.
    fn new<K: SignalKind>(tasks: &TaskGraph, count: usize) -> Self {
        let mut chains = Self {
            parent: (0..count).collect(),
            in_place_output: vec![false; count],
        };
        for (_, operation) in tasks.operations() {
            let Operation::Call(process) = operation else {
                continue;
            };
            for port in process.ports::<K>().in_place.iter() {
                let (input, output) = (port.input.get() as usize, port.output.get() as usize);
                chains.in_place_output[output] = true;
                let (a, b) = (
                    root(&mut chains.parent, input),
                    root(&mut chains.parent, output),
                );
                chains.parent[b] = a;
            }
        }
        chains
    }

    /// The dense index of each value's chain, numbered by the first value of each, and the number of
    /// chains.
    fn indices(mut self) -> (Vec<usize>, usize) {
        let count = self.parent.len();
        let mut index_of_root: Vec<Option<usize>> = vec![None; count];
        let mut next = 0;
        let indices = (0..count)
            .map(|value| {
                let root = root(&mut self.parent, value);
                *index_of_root[root].get_or_insert_with(|| {
                    next += 1;
                    next - 1
                })
            })
            .collect();
        (indices, next)
    }
}

/// The root of `at` in a union-find forest, halving the path on the way.
fn root(parent: &mut [usize], mut at: usize) -> usize {
    while parent[at] != at {
        parent[at] = parent[parent[at]];
        at = parent[at];
    }
    at
}

/// Joins the values of the in-place ports of `tasks`: a port's input and output share one range, so they are one
/// occupant. Returns the occupants, with the length of the longest member, the writer of the head of the chain of
/// in-place ports, the uses of every member and whether any member is pinned, and the occupant of each value.
fn occupants_of<K: SignalKind>(tasks: &TaskGraph, values: Vec<Value>) -> (Vec<Value>, Vec<usize>) {
    let count = values.len();
    let Chains {
        mut parent,
        in_place_output,
    } = Chains::new::<K>(tasks, count);
    let mut slot_of_root: Vec<Option<usize>> = vec![None; count];
    let mut occupant_of = vec![0usize; count];
    let mut occupants: Vec<Value> = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        let root = root(&mut parent, index);
        let slot = *slot_of_root[root].get_or_insert_with(|| {
            occupants.push(Value {
                len: 0,
                writer: value.writer,
                uses: Vec::new(),
                pinned: false,
            });
            occupants.len() - 1
        });
        occupant_of[index] = slot;
        let occupant = &mut occupants[slot];
        occupant.len = occupant.len.max(value.len);
        occupant.pinned |= value.pinned;
        if !in_place_output[index] {
            occupant.writer = value.writer;
        }
        for (task, position) in value.uses {
            match occupant.uses.iter_mut().find(|(other, _)| *other == task) {
                Some(use_) => use_.1 = use_.1.max(position),
                None => occupant.uses.push((task, position)),
            }
        }
    }
    (occupants, occupant_of)
}

/// Places the occupants of `values` by best fit, and gives each value the offset of its occupant.
fn place_values<K: SignalKind>(
    tasks: &TaskGraph,
    values: Vec<Value>,
    reach: &Reach,
) -> (Vec<usize>, usize) {
    let (occupants, occupant_of) = occupants_of::<K>(tasks, values);
    let (offsets, len) = best_fit(&occupants, reach);
    (occupant_of.iter().map(|&at| offsets[at]).collect(), len)
}

/// The tasks that every use of a value leads to, as a bitset: a value is free before a task writes only if the
/// task is in it, or is one of the tasks the value is used in.
fn after_every_use(reach: &Reach, value: &Value, words: usize) -> Vec<u64> {
    let mut after = vec![u64::MAX; words];
    for &(task, _) in &value.uses {
        for (word, bits) in after.iter_mut().zip(reach.row(task)) {
            *word &= bits;
        }
    }
    after
}

/// Whether the memory of `earlier` is free before `later` is written, under the order of `reach`. `after` is
/// [`after_every_use`] of `earlier`.
fn freed_before(reach: &Reach, earlier: &Value, after: &[u64], later: &Value) -> bool {
    if earlier.pinned {
        return false;
    }
    let (target_task, target_position) = later.writer;
    if after[target_task / 64] >> (target_task % 64) & 1 == 1 {
        return true;
    }
    // Not reached from every use: it is still free if the uses in the target's own task come before the writer
    // and the others lead to that task.
    earlier.uses.iter().any(|&(task, _)| task == target_task)
        && earlier.uses.iter().all(|&(task, position)| {
            if task == target_task {
                position < target_position
            } else {
                reach.leads_to(task, target_task)
            }
        })
}

/// For each value, the set of values ordered with it (`⊲` one way or the other), as a row of a bit matrix.
///
/// A value `v` is ordered after `w` (`w ⊲ v`) when `w` is free before `v` is written: the task that writes `v` is in
/// [`after_every_use`] of `w`, or `w` is used in that task and the rule of [`freed_before`] holds. One pass over the
/// tasks in `after_every_use` of each `w` sets the first case for every value written there, and the second case is
/// tested only for the values `w` is used with in a task, so no pair of unrelated values is tested.
struct Sharing {
    words: usize,
    bits: Vec<u64>,
}

impl Sharing {
    fn new(values: &[Value], reach: &Reach) -> Self {
        let count = values.len();
        let words = count.div_ceil(64);
        let mut ordered = Self {
            words,
            bits: vec![0; count * words],
        };
        let tasks = reach.rows();
        let mut written_in: Vec<Vec<usize>> = vec![Vec::new(); tasks];
        let mut used_in: Vec<Vec<usize>> = vec![Vec::new(); tasks];
        for (index, value) in values.iter().enumerate() {
            written_in[value.writer.0].push(index);
            for &(task, _) in &value.uses {
                used_in[task].push(index);
            }
        }
        for (earlier, value) in values.iter().enumerate() {
            if value.pinned {
                continue;
            }
            let after = after_every_use(reach, value, reach.words());
            for (word_at, &word) in after.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let task = word_at * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    for &later in &written_in[task] {
                        ordered.link(earlier, later);
                    }
                }
            }
            for &(task, _) in &value.uses {
                for &later in &written_in[task] {
                    if freed_before(reach, value, &after, &values[later]) {
                        ordered.link(earlier, later);
                    }
                }
            }
        }
        ordered
    }

    /// Records that `earlier` and `later` are ordered with each other, in either direction.
    fn link(&mut self, earlier: usize, later: usize) {
        self.bits[earlier * self.words + later / 64] |= 1 << (later % 64);
        self.bits[later * self.words + earlier / 64] |= 1 << (earlier % 64);
    }

    fn row(&self, value: usize) -> &[u64] {
        &self.bits[value * self.words..(value + 1) * self.words]
    }
}

/// Greedy by size, best fit: the offset of each value and the length of the arena.
///
/// The values are placed longest first. A value takes the smallest gap among the ranges of the placed values it is
/// not ordered with (`⊲`) that is long enough, or the end of those ranges. Values it is ordered with take no room
/// from it, so memory is reused along the order of the task graph and no edge is added for it.
///
/// A placed value is skipped by one bit of the matrix [`Sharing`] holds for it, where the pairwise rule of `⊲` was
/// tested before: the rule is evaluated once for each value and the task it is used in, never for each pair.
fn best_fit(values: &[Value], reach: &Reach) -> (Vec<usize>, usize) {
    let mut by_size: Vec<usize> = (0..values.len()).collect();
    by_size.sort_by_key(|&value| {
        (
            std::cmp::Reverse(values[value].len),
            values[value].writer,
            value,
        )
    });
    let ordered = Sharing::new(values, reach);
    let mut offsets = vec![0usize; values.len()];
    // The placed values by offset: (start, end, value).
    let mut placed: Vec<(usize, usize, usize)> = Vec::with_capacity(values.len());
    let mut top = 0;
    for &value in &by_size {
        let len = values[value].len;
        let row = ordered.row(value);
        let mut cursor = 0;
        let mut best: Option<(usize, usize)> = None;
        for &(start, end, other) in &placed {
            if row[other / 64] >> (other % 64) & 1 == 1 {
                continue;
            }
            if start > cursor {
                let gap = start - cursor;
                if gap >= len && best.is_none_or(|(smallest, _)| gap < smallest) {
                    best = Some((gap, cursor));
                    if gap == len {
                        // No later gap is smaller, and an equal one does not replace it.
                        break;
                    }
                }
            }
            cursor = cursor.max(end);
        }
        let offset = best.map_or(cursor, |(_, start)| start);
        offsets[value] = offset;
        top = top.max(offset + len);
        let at = placed.partition_point(|&(start, end, _)| (start, end) < (offset, offset + len));
        placed.insert(at, (offset, offset + len, value));
    }
    (offsets, top)
}

/// The lengths of the audio values, the lengths of the event values, and which audio values an output reads.
///
/// An event value's length is its rate; `draft` checked that the rates together fit a `usize`.
fn lengths(input: &PlaceInput<'_>) -> (Vec<usize>, Vec<usize>, Vec<bool>) {
    let audio: Vec<usize> = input
        .lowering
        .audio_widths
        .iter()
        .map(|&width| width.count())
        .collect();
    let events: Vec<usize> = input
        .lowering
        .event_rates
        .iter()
        .map(|rate| usize::try_from(rate.get()).expect("draft checked that the rates fit a u32"))
        .collect();
    let mut pinned = vec![false; audio.len()];
    for output in &input.lowering.outputs {
        if let Input::Value(value) = output.value {
            pinned[value.get() as usize] = true;
        }
    }
    (audio, events, pinned)
}

/// The dataflow strategy: greedy by size, best fit, with the reuse of memory decided by the order of the task graph.
///
/// Two values share memory only when one of them is free before the other is written (`⊲`): its writer and every
/// reader come before the writer of the other, by a path between their tasks or by position within one task.
#[derive(Clone, Copy, Debug, Default)]
pub struct BestFit;

impl Place for BestFit {
    fn place(&self, input: &PlaceInput<'_>) -> Storage {
        let (audio, events, pinned) = lengths(input);
        let reach = input.reach;
        let (audio_offsets, audio_len) = place_values::<AudioSignal>(
            input.tasks,
            values_of::<AudioSignal>(input.tasks, &audio, &pinned),
            reach,
        );
        let none = vec![false; events.len()];
        let (event_offsets, event_len) = place_values::<EventSignal>(
            input.tasks,
            values_of::<EventSignal>(input.tasks, &events, &none),
            reach,
        );
        Storage::new(
            arena(audio_len, audio_offsets),
            arena(event_len, event_offsets),
        )
    }
}

/// The stage interval `[first, last]` of each value: from the stage of its writer to the stage of its last reader,
/// and for an output's value to one past the last stage.
fn intervals<K: SignalKind>(
    tasks: &TaskGraph,
    stage_of_task: &[usize],
    count: usize,
    pinned: &[bool],
    after_last: usize,
) -> Vec<(usize, usize)> {
    let mut intervals = vec![(usize::MAX, 0usize); count];
    for (at, operation) in tasks.operations() {
        let stage = stage_of_task[at.task.index()];
        for value in operation.writes::<K>() {
            let interval = &mut intervals[value.get() as usize];
            interval.0 = interval.0.min(stage);
            interval.1 = interval.1.max(stage);
        }
        for value in operation.reads::<K>() {
            let interval = &mut intervals[value.get() as usize];
            interval.1 = interval.1.max(stage);
        }
    }
    for (interval, &pinned) in intervals.iter_mut().zip(pinned) {
        if pinned {
            interval.1 = after_last;
        }
    }
    intervals
}

/// Left-edge colouring of values of `lengths` with stage `intervals`: a value takes the lowest buffer of its length
/// that is free when it starts. Returns the buffer of each value and the length of each buffer.
fn colour(lengths: &[usize], intervals: &[(usize, usize)]) -> (Vec<usize>, Vec<usize>) {
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|&value| (intervals[value].0, value));
    let mut buffer_of = vec![0usize; lengths.len()];
    let mut buffer_lengths: Vec<usize> = Vec::new();
    let mut free: BTreeMap<usize, std::collections::BTreeSet<usize>> = BTreeMap::new();
    let mut busy: BTreeMap<usize, BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
    for value in order {
        let length = lengths[value];
        let (first, last) = intervals[value];
        let busy_of_length = busy.entry(length).or_default();
        let released: Vec<usize> = busy_of_length.range(..first).map(|(&end, _)| end).collect();
        for end in released {
            for buffer in busy_of_length.remove(&end).unwrap_or_default() {
                free.entry(length).or_default().insert(buffer);
            }
        }
        let buffer = match free.entry(length).or_default().pop_first() {
            Some(buffer) => buffer,
            None => {
                buffer_lengths.push(length);
                buffer_lengths.len() - 1
            }
        };
        busy_of_length
            .entry(last.max(first))
            .or_default()
            .push(buffer);
        buffer_of[value] = buffer;
    }
    (buffer_of, buffer_lengths)
}

/// [`colour`] over the in-place chains of `tasks`: a chain takes one buffer, as long as its longest
/// value, for the union of its values' intervals. Returns the buffer of each value and the length of
/// each buffer.
fn colour_chains<K: SignalKind>(
    tasks: &TaskGraph,
    lengths: &[usize],
    intervals: &[(usize, usize)],
) -> (Vec<usize>, Vec<usize>) {
    let (chain_of, chains) = Chains::new::<K>(tasks, lengths.len()).indices();
    let mut chain_lengths = vec![0usize; chains];
    let mut chain_intervals = vec![(usize::MAX, 0usize); chains];
    for (value, &chain) in chain_of.iter().enumerate() {
        chain_lengths[chain] = chain_lengths[chain].max(lengths[value]);
        let (first, last) = intervals[value];
        let interval = &mut chain_intervals[chain];
        *interval = (interval.0.min(first), interval.1.max(last));
    }
    let (buffer_of_chain, buffers) = colour(&chain_lengths, &chain_intervals);
    (
        chain_of
            .iter()
            .map(|&chain| buffer_of_chain[chain])
            .collect(),
        buffers,
    )
}

/// An arena that holds the buffers one after another, and the offset of each value: the offset of its buffer.
fn arena_of_buffers<K: SignalKind>(
    buffer_of: &[usize],
    buffer_lengths: &[usize],
) -> ValueLayout<K> {
    let mut starts = Vec::with_capacity(buffer_lengths.len());
    let mut len = 0;
    for &buffer in buffer_lengths {
        starts.push(len);
        len += buffer;
    }
    arena(
        len,
        buffer_of.iter().map(|&buffer| starts[buffer]).collect(),
    )
}

/// The arena of `len` units with these offsets.
///
/// # Panics
///
/// If `len` passes `u32::MAX`: draft checked that the values fit an arena side by side, and no placement
/// is longer than that.
fn arena<K: SignalKind>(len: usize, offsets: Vec<usize>) -> ValueLayout<K> {
    let unit =
        |count: usize| u32::try_from(count).expect("draft checked that the arena fits a u32");
    ValueLayout::new(unit(len), offsets.into_iter().map(unit))
}

/// The placement of the stage design: values of the same length share a buffer only when their stage intervals are
/// disjoint (left-edge colouring, optimal for equal lengths), and the buffers lie one after another in the arena.
///
/// A stage is a level of the task graph, and the colouring is safe only when every task of a level precedes every
/// task of the next, as [`StageLayers`](crate::StageLayers) makes it. Against any other order the verifier refuses
/// the draft.
#[derive(Clone, Copy, Debug, Default)]
pub struct SizeClasses;

impl Place for SizeClasses {
    fn place(&self, input: &PlaceInput<'_>) -> Storage {
        let (audio, events, pinned) = lengths(input);
        // Every edge leads to a later task, so one pass in task order finds each level.
        let mut level = vec![0usize; input.tasks.len()];
        for task in 0..input.tasks.len() {
            for to in successors(input.tasks, task) {
                level[to] = level[to].max(level[task] + 1);
            }
        }
        let after_last = level.iter().max().map_or(0, |top| top + 1);
        let audio_intervals =
            intervals::<AudioSignal>(input.tasks, &level, audio.len(), &pinned, after_last);
        let none = vec![false; events.len()];
        let event_intervals =
            intervals::<EventSignal>(input.tasks, &level, events.len(), &none, after_last);
        let (audio_buffer, audio_buffers) =
            colour_chains::<AudioSignal>(input.tasks, &audio, &audio_intervals);
        let (event_buffer, event_buffers) =
            colour_chains::<EventSignal>(input.tasks, &events, &event_intervals);
        Storage::new(
            arena_of_buffers(&audio_buffer, &audio_buffers),
            arena_of_buffers(&event_buffer, &event_buffers),
        )
    }
}
