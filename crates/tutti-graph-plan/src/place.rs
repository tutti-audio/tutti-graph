//! Placement: offsets in the audio arena and the event arena.

use crate::reach::{Reach, successors};
use crate::strategy::{Place, PlaceInput};
use std::collections::BTreeMap;
use tutti_graph_spec::{
    AudioSignal, BitMatrix, DisjointSets, EventSignal, Input, Operation, SignalKind, Storage,
    TaskGraph, ValueLayout,
};

/// A place in the task graph: a task and a position in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TaskPosition {
    task: usize,
    position: usize,
}

/// What placement needs of one value: how long it is, where its writer is, where its readers are, and whether an
/// output reads it after the last task.
struct PlacedValue {
    len: usize,
    /// The place of the writer.
    writer: Option<TaskPosition>,
    /// The places of the writer and the readers, the last position of each task once.
    uses: Vec<TaskPosition>,
    pinned: bool,
}

impl PlacedValue {
    /// Notes a use at `at`: the last position of a task is the one kept.
    fn note_use(&mut self, at: TaskPosition) {
        match self.uses.iter_mut().find(|used| used.task == at.task) {
            Some(used) => used.position = used.position.max(at.position),
            None => self.uses.push(at),
        }
    }
}

/// The values of signal `K`, by id: their lengths, from `sizes`, and their places in `tasks`.
fn placed_values_of<K: SignalKind>(
    tasks: &TaskGraph,
    lengths: &[usize],
    pinned: &[bool],
) -> Vec<PlacedValue> {
    let mut values: Vec<PlacedValue> = lengths
        .iter()
        .zip(pinned)
        .map(|(&len, &pinned)| PlacedValue {
            len,
            writer: None,
            uses: Vec::new(),
            pinned,
        })
        .collect();
    for (at, operation) in tasks.operations() {
        let place = TaskPosition {
            task: at.task.index(),
            position: at.index() as usize,
        };
        for value in operation.writes::<K>() {
            let value = &mut values[value.get() as usize];
            value.writer = Some(place);
            value.note_use(place);
        }
        for value in operation.reads::<K>() {
            values[value.get() as usize].note_use(place);
        }
    }
    values
}

/// The in-place chains of one signal: a union-find forest in which an in-place port's input and output
/// have one root, and which values are the output of an in-place port.
struct Chains {
    sets: DisjointSets,
    in_place_output: Vec<bool>,
}

impl Chains {
    /// The chains of the `count` values of signal `K` in `tasks`.
    fn new<K: SignalKind>(tasks: &TaskGraph, count: usize) -> Self {
        let mut chains = Self {
            sets: DisjointSets::new(count),
            in_place_output: vec![false; count],
        };
        for (_, operation) in tasks.operations() {
            let Operation::Call(process) = operation else {
                continue;
            };
            for port in process.ports::<K>().in_place.iter() {
                let (input, output) = (port.input.get() as usize, port.output.get() as usize);
                chains.in_place_output[output] = true;
                chains.sets.join(input, output);
            }
        }
        chains
    }

    /// The dense index of each value's chain, numbered by the first value of each, and the number of
    /// chains.
    fn indices(mut self) -> (Vec<usize>, usize) {
        let count = self.sets.len();
        let mut index_of_root: Vec<Option<usize>> = vec![None; count];
        let mut next = 0;
        let indices = (0..count)
            .map(|value| {
                let root = self.sets.root(value);
                *index_of_root[root].get_or_insert_with(|| {
                    next += 1;
                    next - 1
                })
            })
            .collect();
        (indices, next)
    }
}

/// Joins the values of the in-place ports of `tasks`: a port's input and output share one range, so they are one
/// occupant. Returns the occupants, with the length of the longest member, the writer of the head of the chain of
/// in-place ports, the uses of every member and whether any member is pinned, and the occupant of each value.
fn occupants_of<K: SignalKind>(
    tasks: &TaskGraph,
    values: Vec<PlacedValue>,
) -> (Vec<PlacedValue>, Vec<usize>) {
    let count = values.len();
    let Chains {
        mut sets,
        in_place_output,
    } = Chains::new::<K>(tasks, count);
    let mut slot_of_root: Vec<Option<usize>> = vec![None; count];
    let mut occupant_of = vec![0usize; count];
    let mut occupants: Vec<PlacedValue> = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        let root = sets.root(index);
        let slot = *slot_of_root[root].get_or_insert_with(|| {
            occupants.push(PlacedValue {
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
        for used in value.uses {
            occupant.note_use(used);
        }
    }
    (occupants, occupant_of)
}

/// Places the occupants of `values` by best fit, and gives each value the offset of its occupant.
fn place_values<K: SignalKind>(
    tasks: &TaskGraph,
    values: Vec<PlacedValue>,
    reach: &Reach,
) -> (Vec<usize>, usize) {
    let (occupants, occupant_of) = occupants_of::<K>(tasks, values);
    let (offsets, len) = best_fit(&occupants, reach);
    (occupant_of.iter().map(|&at| offsets[at]).collect(), len)
}

/// The tasks that every use of a value leads to, as a one-row bit matrix: a value is free before a task writes
/// only if the task is in it, or is one of the tasks the value is used in.
fn tasks_after_all_uses(reach: &Reach, value: &PlacedValue) -> BitMatrix {
    let table = reach.table();
    let mut after = BitMatrix::new(1, table.columns());
    after.fill_row(0);
    for used in &value.uses {
        after.intersect_row_from(0, table, used.task);
    }
    after
}

/// Whether the memory of `earlier` is free before `later` is written, under the order of `reach`. `after` is
/// [`tasks_after_all_uses`] of `earlier`.
///
/// `Plan::verify` checks the placement by the same rule, stated plainly in code of its own.
fn freed_before(
    reach: &Reach,
    earlier: &PlacedValue,
    after: &BitMatrix,
    later: &PlacedValue,
) -> bool {
    if earlier.pinned {
        return false;
    }
    let target = later.writer.expect("a value that is placed has a writer");
    if after.contains(0, target.task) {
        return true;
    }
    // Not reached from every use: it is still free if the uses in the target's own task come before the writer
    // and the others lead to that task.
    earlier.uses.iter().any(|used| used.task == target.task)
        && earlier.uses.iter().all(|used| {
            if used.task == target.task {
                used.position < target.position
            } else {
                reach.leads_to(used.task, target.task)
            }
        })
}

/// For each value, the set of values it may share memory with, as a row of a bit matrix: the values that one of
/// the two is free before the other is written.
///
/// A value `v` may share with `w` when `w` is free before `v` is written (see [`freed_before`]): the task that
/// writes `v` is in [`tasks_after_all_uses`] of `w`, or `w` is used in that task and the rule of [`freed_before`]
/// holds. One pass over the tasks in `tasks_after_all_uses` of each `w` sets the first case for every value written
/// there, and the second case is tested only for the values `w` is used with in a task, so no pair of unrelated
/// values is tested. The relation is symmetric: the matrix has both bits of a pair.
struct Sharing {
    may_share: ShareMatrix,
}

impl Sharing {
    fn new(values: &[PlacedValue], reach: &Reach) -> Self {
        let count = values.len();
        let mut may_share = ShareMatrix::new(count);
        let tasks = reach.rows();
        let mut written_in: Vec<Vec<usize>> = vec![Vec::new(); tasks];
        let mut used_in: Vec<Vec<usize>> = vec![Vec::new(); tasks];
        for (index, value) in values.iter().enumerate() {
            if let Some(writer) = value.writer {
                written_in[writer.task].push(index);
            }
            for used in &value.uses {
                used_in[used.task].push(index);
            }
        }
        let mut link = |earlier: usize, later: usize| may_share.insert(earlier, later);
        for (earlier, value) in values.iter().enumerate() {
            if value.pinned {
                continue;
            }
            let after = tasks_after_all_uses(reach, value);
            for task in after.iter_ones(0) {
                for &later in &written_in[task] {
                    link(earlier, later);
                }
            }
            for used in &value.uses {
                for &later in &written_in[used.task] {
                    if freed_before(reach, value, &after, &values[later]) {
                        link(earlier, later);
                    }
                }
            }
        }
        may_share.symmetrize();
        Self { may_share }
    }
}

/// A square bit matrix of `count` rows, stored with a multiple of 64 rows and columns so that [`symmetrize`] works
/// on 64 by 64 blocks.
///
/// [`symmetrize`]: ShareMatrix::symmetrize
struct ShareMatrix {
    /// Words in a row, which is also the number of 64-row blocks.
    stride: usize,
    words: Vec<u64>,
}

impl ShareMatrix {
    const BITS: usize = u64::BITS as usize;

    fn new(count: usize) -> Self {
        let stride = count.div_ceil(Self::BITS);
        Self {
            stride,
            words: vec![0; stride * Self::BITS * stride],
        }
    }

    fn insert(&mut self, row: usize, column: usize) {
        self.words[row * self.stride + column / Self::BITS] |= 1 << (column % Self::BITS);
    }

    #[cfg(test)]
    fn contains(&self, row: usize, column: usize) -> bool {
        self.row(row)[column / Self::BITS] >> (column % Self::BITS) & 1 == 1
    }

    fn row(&self, row: usize) -> &[u64] {
        &self.words[row * self.stride..(row + 1) * self.stride]
    }

    /// Sets the bit `(column, row)` for every bit `(row, column)` that is set, a block at a time.
    fn symmetrize(&mut self) {
        let stride = self.stride;
        let block = |at: &Self, row: usize, column: usize| -> [u64; 64] {
            std::array::from_fn(|i| at.words[(row * 64 + i) * stride + column])
        };
        for row in 0..stride {
            for column in row..stride {
                let mut upper = block(self, row, column);
                let mut lower = block(self, column, row);
                transpose(&mut upper);
                transpose(&mut lower);
                for i in 0..64 {
                    self.words[(row * 64 + i) * stride + column] |= lower[i];
                    self.words[(column * 64 + i) * stride + row] |= upper[i];
                }
            }
        }
    }
}

/// Transposes a 64 by 64 bit block whose bit `c` of word `r` is the element `(r, c)`.
fn transpose(block: &mut [u64; 64]) {
    let mut half = 32;
    let mut low = 0x0000_0000_ffff_ffff_u64;
    while half != 0 {
        let mut at = 0;
        while at < 64 {
            let swap = ((block[at] >> half) ^ block[at + half]) & low;
            block[at] ^= swap << half;
            block[at + half] ^= swap;
            at = (at + half + 1) & !half;
        }
        half >>= 1;
        low ^= low << half;
    }
}

/// A placed value: the range of the arena it takes.
#[derive(Clone, Copy)]
struct PlacedRange {
    start: usize,
    end: usize,
    value: usize,
}

/// The offset for a value of `len` among `placed`, which is sorted by start: the start of the smallest gap that is
/// long enough between the ranges it may not share with, or the end of those ranges. A value in `may_share` takes
/// no room from it.
fn smallest_gap(placed: &[PlacedRange], may_share: &[u64], len: usize) -> usize {
    let mut cursor = 0;
    // The size of the best gap so far and where it starts.
    let mut best: Option<(usize, usize)> = None;
    for range in placed {
        if may_share[range.value / 64] >> (range.value % 64) & 1 == 1 {
            continue;
        }
        if range.start > cursor {
            let gap = range.start - cursor;
            if gap >= len && best.is_none_or(|(smallest, _)| gap < smallest) {
                best = Some((gap, cursor));
                if gap == len {
                    // No later gap is smaller, and an equal one does not replace it.
                    break;
                }
            }
        }
        cursor = cursor.max(range.end);
    }
    best.map_or(cursor, |(_, start)| start)
}

/// Greedy by size, best fit: the offset of each value and the length of the arena.
///
/// The values are placed longest first. A value takes the smallest gap among the ranges of the placed values it may
/// not share memory with that is long enough, or the end of those ranges. Values it may share with take no room
/// from it, so memory is reused along the order of the task graph and no edge is added for it.
///
/// A placed value is skipped by one bit of the matrix [`Sharing`] holds for it: the rule of [`freed_before`] is
/// evaluated once for each value and the task it is used in, never for each pair.
fn best_fit(values: &[PlacedValue], reach: &Reach) -> (Vec<usize>, usize) {
    let mut by_size: Vec<usize> = (0..values.len()).collect();
    by_size.sort_by_key(|&value| {
        (
            std::cmp::Reverse(values[value].len),
            values[value].writer.is_none(),
            values[value].writer,
            value,
        )
    });
    let sharing = Sharing::new(values, reach);
    let lengths: Vec<usize> = values.iter().map(|value| value.len).collect();
    let offsets = pack(&by_size, &lengths, &sharing.may_share);
    let top = offsets
        .iter()
        .zip(&lengths)
        .map(|(&offset, &len)| offset + len)
        .max()
        .unwrap_or(0);
    (offsets, top)
}

/// The offset of each value of `lengths`, placed in `order`: each takes [`smallest_gap`] among the ranges placed
/// before it, with the values in its row of `may_share` taking no room.
fn pack(order: &[usize], lengths: &[usize], may_share: &ShareMatrix) -> Vec<usize> {
    let mut offsets = vec![0usize; lengths.len()];
    // The placed values, sorted by start and then by end.
    let mut placed: Vec<PlacedRange> = Vec::with_capacity(lengths.len());
    for &value in order {
        let len = lengths[value];
        let offset = smallest_gap(&placed, may_share.row(value), len);
        offsets[value] = offset;
        let at = placed.partition_point(|range| (range.start, range.end) < (offset, offset + len));
        placed.insert(
            at,
            PlacedRange {
                start: offset,
                end: offset + len,
                value,
            },
        );
    }
    offsets
}

/// The lengths of the audio values, the lengths of the event values, and which audio values an output reads.
///
/// An event value's length is its rate; `draft` checked that the rates together fit a `usize`.
fn value_sizes(input: &PlaceInput<'_>) -> (Vec<usize>, Vec<usize>, Vec<bool>) {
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
/// Two values share memory only when one of them is free before the other is written: its writer and every
/// reader come before the writer of the other, by a path between their tasks or by position within one task.
#[derive(Clone, Copy, Debug, Default)]
pub struct BestFit;

impl Place for BestFit {
    fn place(&self, input: &PlaceInput<'_>) -> Storage {
        let (audio, events, pinned) = value_sizes(input);
        let reach = input.reach;
        let (audio_offsets, audio_len) = place_values::<AudioSignal>(
            input.tasks,
            placed_values_of::<AudioSignal>(input.tasks, &audio, &pinned),
            reach,
        );
        let none = vec![false; events.len()];
        let (event_offsets, event_len) = place_values::<EventSignal>(
            input.tasks,
            placed_values_of::<EventSignal>(input.tasks, &events, &none),
            reach,
        );
        Storage::new(
            arena(audio_len, audio_offsets),
            arena(event_len, event_offsets),
        )
    }
}

/// The stages a value is live in, from `first` to `last`.
#[derive(Clone, Copy)]
struct StageSpan {
    first: usize,
    last: usize,
}

impl StageSpan {
    /// The span of a value no operation touched: it starts after every stage and ends before every one.
    const EMPTY: Self = Self {
        first: usize::MAX,
        last: 0,
    };

    /// The span that holds both `self` and `other`.
    fn merge(&mut self, other: Self) {
        self.first = self.first.min(other.first);
        self.last = self.last.max(other.last);
    }

    /// The span that also holds `stage`.
    fn include(&mut self, stage: usize) {
        self.first = self.first.min(stage);
        self.last = self.last.max(stage);
    }
}

/// The stage span of each value: from the stage of its writer to the stage of its last reader, and for an output's
/// value to one past the last stage.
fn stage_spans<K: SignalKind>(
    tasks: &TaskGraph,
    stage_of_task: &[usize],
    count: usize,
    pinned: &[bool],
    after_last: usize,
) -> Vec<StageSpan> {
    let mut spans = vec![StageSpan::EMPTY; count];
    for (at, operation) in tasks.operations() {
        let stage = stage_of_task[at.task.index()];
        for value in operation.writes::<K>() {
            spans[value.get() as usize].include(stage);
        }
        for value in operation.reads::<K>() {
            let span = &mut spans[value.get() as usize];
            span.last = span.last.max(stage);
        }
    }
    for (span, &pinned) in spans.iter_mut().zip(pinned) {
        if pinned {
            span.last = after_last;
        }
    }
    spans
}

/// Left-edge assignment of buffers to values of `lengths` with stage `spans`: a value takes the lowest buffer of its
/// length that is free when it starts. Returns the buffer of each value and the length of each buffer.
fn assign_buffers(lengths: &[usize], spans: &[StageSpan]) -> (Vec<usize>, Vec<usize>) {
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|&value| (spans[value].first, value));
    let mut buffer_of = vec![0usize; lengths.len()];
    let mut buffer_lengths: Vec<usize> = Vec::new();
    let mut free: BTreeMap<usize, std::collections::BTreeSet<usize>> = BTreeMap::new();
    let mut busy: BTreeMap<usize, BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
    for value in order {
        let length = lengths[value];
        let StageSpan { first, last } = spans[value];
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

/// [`assign_buffers`] over the in-place chains of `tasks`: a chain takes one buffer, as long as its longest
/// value, for the union of its values' spans. Returns the buffer of each value and the length of
/// each buffer.
fn assign_chain_buffers<K: SignalKind>(
    tasks: &TaskGraph,
    lengths: &[usize],
    spans: &[StageSpan],
) -> (Vec<usize>, Vec<usize>) {
    let (chain_of, chains) = Chains::new::<K>(tasks, lengths.len()).indices();
    let mut chain_lengths = vec![0usize; chains];
    let mut chain_spans = vec![StageSpan::EMPTY; chains];
    for (value, &chain) in chain_of.iter().enumerate() {
        chain_lengths[chain] = chain_lengths[chain].max(lengths[value]);
        chain_spans[chain].merge(spans[value]);
    }
    let (buffer_of_chain, buffers) = assign_buffers(&chain_lengths, &chain_spans);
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

/// The placement of the staged strategy: values of the same length share a buffer only when their stage spans are
/// disjoint (left-edge assignment, optimal for equal lengths), and the buffers lie one after another in the arena.
///
/// A stage is a level of the task graph, and the assignment is safe only when every task of a level precedes every
/// task of the next, as [`StageLayers`](crate::StageLayers) makes it. Against any other order the verifier refuses
/// the draft.
#[derive(Clone, Copy, Debug, Default)]
pub struct SizeClasses;

impl Place for SizeClasses {
    fn place(&self, input: &PlaceInput<'_>) -> Storage {
        let (audio, events, pinned) = value_sizes(input);
        // Every edge leads to a later task, so one pass in task order finds each level.
        let mut level = vec![0usize; input.tasks.len()];
        for task in 0..input.tasks.len() {
            for to in successors(input.tasks, task) {
                level[to] = level[to].max(level[task] + 1);
            }
        }
        let after_last = level.iter().max().map_or(0, |top| top + 1);
        let audio_spans =
            stage_spans::<AudioSignal>(input.tasks, &level, audio.len(), &pinned, after_last);
        let none = vec![false; events.len()];
        let event_spans =
            stage_spans::<EventSignal>(input.tasks, &level, events.len(), &none, after_last);
        let (audio_buffer, audio_buffers) =
            assign_chain_buffers::<AudioSignal>(input.tasks, &audio, &audio_spans);
        let (event_buffer, event_buffers) =
            assign_chain_buffers::<EventSignal>(input.tasks, &events, &event_spans);
        Storage::new(
            arena_of_buffers(&audio_buffer, &audio_buffers),
            arena_of_buffers(&event_buffer, &event_buffers),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed-seed xorshift generator.
    struct Random(u64);

    impl Random {
        fn below(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % bound as u64) as usize
        }
    }

    /// The rule in plain words, over the units of the arena: a unit is taken when a placed value that the new value
    /// may not share with covers it. A gap is a run of free units with a taken unit after it; the value takes the
    /// start of the shortest gap that is long enough, the lowest of equals, else the unit after the last taken one.
    fn plain_offsets(order: &[usize], lengths: &[usize], may_share: &ShareMatrix) -> Vec<usize> {
        let mut offsets = vec![0usize; lengths.len()];
        let mut placed: Vec<usize> = Vec::new();
        for &value in order {
            let mut taken: Vec<bool> = Vec::new();
            for &other in &placed {
                if !may_share.contains(value, other) {
                    taken.resize(taken.len().max(offsets[other] + lengths[other]), false);
                    for unit in &mut taken[offsets[other]..offsets[other] + lengths[other]] {
                        *unit = true;
                    }
                }
            }
            let mut best: Option<(usize, usize)> = None;
            let mut unit = 0;
            while unit < taken.len() {
                if taken[unit] {
                    unit += 1;
                    continue;
                }
                let start = unit;
                while unit < taken.len() && !taken[unit] {
                    unit += 1;
                }
                let gap = unit - start;
                if unit < taken.len() && gap >= lengths[value] && best.is_none_or(|(n, _)| gap < n)
                {
                    best = Some((gap, start));
                }
            }
            offsets[value] = best.map_or(taken.len(), |(_, start)| start);
            placed.push(value);
        }
        offsets
    }

    /// The placement equals the plain rule over random lengths and random sets of values that take no room from
    /// each other, with lengths small enough that gaps tie and ranges touch.
    #[test]
    fn placement_equals_the_plain_best_fit_rule() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for case in 0..500 {
            let count = 1 + random.below(120);
            let longest = [2, 4, 9, 40][case % 4];
            let lengths: Vec<usize> = (0..count).map(|_| 1 + random.below(longest)).collect();
            let density = [0, 1, 3, 6, 9][case % 5];
            let mut may_share = ShareMatrix::new(count);
            for value in 0..count {
                for other in 0..count {
                    if other != value && random.below(10) < density {
                        may_share.insert(value, other);
                    }
                }
            }
            let mut order: Vec<usize> = (0..count).collect();
            order.sort_by_key(|&value| std::cmp::Reverse(lengths[value]));
            assert_eq!(
                pack(&order, &lengths, &may_share),
                plain_offsets(&order, &lengths, &may_share),
                "case {case}"
            );
        }
    }

    /// A symmetrized matrix has the bit `(a, b)` exactly when the input has `(a, b)` or `(b, a)`.
    #[test]
    fn symmetrize_is_the_union_with_the_transpose() {
        let mut random = Random(0x1234_5678_9abc_def1);
        for count in [1, 63, 64, 65, 130, 200] {
            let mut matrix = ShareMatrix::new(count);
            let mut input = vec![false; count * count];
            for row in 0..count {
                for column in 0..count {
                    if random.below(7) == 0 {
                        matrix.insert(row, column);
                        input[row * count + column] = true;
                    }
                }
            }
            matrix.symmetrize();
            for row in 0..count {
                for column in 0..count {
                    assert_eq!(
                        matrix.contains(row, column),
                        input[row * count + column] || input[column * count + row],
                        "{row},{column} of {count}"
                    );
                }
            }
        }
    }
}
