//! The event arena: one range of slots for every event value, shared by values that are not live together.

use crate::support::{diamond, random_graph};
use tutti_graph_plan::{Strategy, Weights, compile};
use tutti_graph_spec::Draft;

/// `(placed, values)`: the slots of the arena the plan places, and the sum of the values' rates.
fn event_memory(draft: &Draft) -> (u64, u64) {
    let values = draft.program.events.iter().map(|rate| rate.get()).sum();
    (draft.storage.events.len as u64, values)
}

#[test]
fn the_event_arena_places_no_more_slots_than_the_values_hold_and_shares_them() {
    let mut shared = 0;
    for seed in 1..=60u64 {
        let topology = random_graph(seed, 4 + seed % 20, 1 + seed % 3);
        let plan = compile(
            &topology,
            &tutti_graph_spec::RateFloors::new(),
            &Weights::default(),
            &Strategy::default(),
        )
        .unwrap();
        let (placed, values) = event_memory(plan.draft());
        assert!(placed <= values, "seed {seed}: placed {placed} of {values}");
        shared += usize::from(placed < values);
    }
    assert!(shared > 0, "no random graph shared an event slot");
    let plan = compile(
        &diamond(),
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let (placed, values) = event_memory(plan.draft());
    assert!(placed <= values);
}
