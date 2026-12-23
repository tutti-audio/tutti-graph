//! D80 (the node's side): a rate's window spans a change of plan. The renderer copies the frames a
//! port's rate kept into the port's next rate, whose ring may be larger than its rate so that frames
//! a larger earlier rate admitted still count.

use crate::config;
use tutti_events::Timed;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, EventPortState, FixedRate, Io, OutputFrame, PortViews, Rate,
    RateLimiter, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The window of every rate here: the test configuration's largest block, 64 frames.
const WINDOW: u64 = 64;

fn rate_limiter(rate: u64, capacity: u64) -> RateLimiter {
    RateLimiter::with_capacity(
        Rate::new(rate),
        Rate::new(capacity),
        config(RenderMode::Realtime).max_block(),
    )
    .unwrap()
}

/// Pushes one event at each of `offsets` in a block of 16 frames that starts at `start`, through
/// an event output whose rate is `state`'s, and says which were taken.
fn push(state: &mut EventPortState, start: u64, offsets: &[usize]) -> Vec<bool> {
    let mut declaration = Declaration::new();
    let port = declaration.event_output(FixedRate::new(1).unwrap());
    let mut slots = vec![
        Timed {
            offset: Samples::ZERO,
            value: Ump::default(),
        };
        offsets.len()
    ];
    state.set_len(0);
    let mut views = PortViews::<f32>::new();
    views.push_event_output(&mut slots, state).unwrap();
    let frame = OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    let mut io = Io::new(&mut views, Samples::new(16), frame).unwrap();
    let mut writer = io.event_output(port);
    offsets
        .iter()
        .map(|&offset| {
            writer
                .push(Timed {
                    offset: Samples::new(offset),
                    value: Ump::default(),
                })
                .is_ok()
        })
        .collect()
}

#[test]
fn a_rate_copied_into_the_next_plan_keeps_counting_the_frames_of_the_last() {
    let mut first = EventPortState::new(rate_limiter(2, 2));
    assert_eq!(push(&mut first, 0, &[3, 4, 5]), [true, true, false]);
    // The same rate in the next plan, from frame 16: the two events at 3 and 4 are in its window.
    let mut next = EventPortState::new(rate_limiter(2, 2));
    next.limiter_mut().copy_from(first.limiter());
    assert_eq!(push(&mut next, 16, &[0]), [false]);
    // The event at frame 3 leaves the window at 3 + 64, so one more is allowed there and not before.
    assert_eq!(push(&mut next, WINDOW + 2, &[0, 1]), [false, true]);
}

#[test]
fn a_rate_made_empty_at_a_new_plan_would_take_its_rate_again_inside_one_window() {
    // The contrast the copy prevents: without it, two events at 3 and 4 and two more at 16 fall in
    // one window of 64 frames.
    let mut first = EventPortState::new(rate_limiter(2, 2));
    assert_eq!(push(&mut first, 0, &[3, 4]), [true, true]);
    let mut fresh = EventPortState::new(rate_limiter(2, 2));
    assert_eq!(push(&mut fresh, 16, &[0, 1]), [true, true]);
}

#[test]
fn a_ring_keeps_counting_the_frames_it_was_given_at_a_capacity_above_its_rate() {
    // Four events under a rate of 4, then a plan that lowers the rate to 1 with room for 4 frames,
    // then one that raises it to 4 again, all inside one window.
    let mut four = EventPortState::new(rate_limiter(4, 4));
    assert_eq!(push(&mut four, 0, &[0, 1, 2, 3]), [true; 4]);
    let mut one = EventPortState::new(rate_limiter(1, 4));
    one.limiter_mut().copy_from(four.limiter());
    assert_eq!(push(&mut one, 16, &[0]), [false]);
    let mut again = EventPortState::new(rate_limiter(4, 4));
    again.limiter_mut().copy_from(one.limiter());
    // The four frames are still in the window, so the raised rate takes nothing until frame 64.
    assert_eq!(push(&mut again, 32, &[0]), [false]);
    // At frame 64 the frame 0 has left the window and the frame 1 has not: one more, not two.
    assert_eq!(push(&mut again, WINDOW, &[0, 0]), [true, false]);
}

#[test]
fn a_ring_only_as_large_as_a_lowered_rate_forgets_frames_a_raised_rate_then_admits_past() {
    // The same plans with the lowered rate's ring of 1 slot: it keeps only the newest frame, and
    // the raised rate takes three more inside the window, seven in all. This is why the renderer
    // gives a ring the carried rate as its capacity.
    let mut four = EventPortState::new(rate_limiter(4, 4));
    assert_eq!(push(&mut four, 0, &[0, 1, 2, 3]), [true; 4]);
    let mut one = EventPortState::new(rate_limiter(1, 1));
    one.limiter_mut().copy_from(four.limiter());
    let mut again = EventPortState::new(rate_limiter(4, 4));
    again.limiter_mut().copy_from(one.limiter());
    assert_eq!(
        push(&mut again, 32, &[0, 1, 2, 3]),
        [true, true, true, false]
    );
}

#[test]
fn a_lowered_rate_counts_its_newest_frames_not_its_oldest() {
    // Frames 0, 1, 2 and 60 under a rate of 4, then a rate of 1 with room for all four. At frame
    // 65 the oldest, 0, is a window old, but the newest, 60, is not: the event is refused.
    let mut four = EventPortState::new(rate_limiter(4, 4));
    assert_eq!(push(&mut four, 0, &[0, 1, 2]), [true; 3]);
    assert_eq!(push(&mut four, 48, &[12]), [true]);
    let mut one = EventPortState::new(rate_limiter(1, 4));
    one.limiter_mut().copy_from(four.limiter());
    assert_eq!(push(&mut one, WINDOW, &[1]), [false]);
    assert_eq!(push(&mut one, 60 + WINDOW, &[0]), [true]);
}

#[test]
fn a_ring_is_never_smaller_than_its_rate() {
    let mut two = EventPortState::new(rate_limiter(2, 1));
    assert_eq!(two.limiter().capacity(), 2);
    assert_eq!(push(&mut two, 0, &[0, 1, 2]), [true, true, false]);
}

#[test]
fn a_rate_whose_ring_memory_cannot_give_is_refused_by_name() {
    let refused = RateLimiter::new(
        Rate::new(u64::MAX),
        config(RenderMode::Realtime).max_block(),
    )
    .unwrap_err();
    assert_eq!(refused.slots(), u64::MAX);
    assert!(
        std::error::Error::source(&refused).is_some(),
        "the cause is kept"
    );
}
