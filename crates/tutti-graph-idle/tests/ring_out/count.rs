use tutti_graph_idle::RingOut;
use tutti_units::{Latency, Samples, Tail};

const BLOCK: Samples = Samples::new(64);

fn finite_ring_out(frames: usize) -> RingOut {
    RingOut::new(Latency::ZERO, Tail::Finite(Samples::new(frames)))
}

#[test]
fn a_tail_of_100_frames_is_rung_out_on_the_second_silent_block_of_64() {
    let mut ring = finite_ring_out(100);
    assert!(
        !ring.count_block(true, BLOCK),
        "64 frames of silence are short of 100"
    );
    assert!(
        ring.count_block(true, BLOCK),
        "128 frames of silence cover 100"
    );
    assert!(
        ring.count_block(true, BLOCK),
        "it stays rung out while the silence goes on"
    );
}

#[test]
fn a_tail_is_rung_out_at_exactly_its_length() {
    let mut ring = finite_ring_out(128);
    assert!(!ring.count_block(true, BLOCK));
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn a_block_with_sound_starts_the_count_again() {
    let mut ring = finite_ring_out(100);
    assert!(!ring.count_block(true, BLOCK));
    assert!(
        !ring.count_block(false, BLOCK),
        "a block with sound is never rung out"
    );
    assert!(
        !ring.count_block(true, BLOCK),
        "the 64 frames before the sound no longer count"
    );
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn no_tail_is_rung_out_on_the_first_silent_block_and_not_on_a_block_with_sound() {
    let mut ring = RingOut::new(Latency::ZERO, Tail::None);
    assert!(!ring.count_block(false, BLOCK));
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn an_unbounded_or_unknown_tail_is_never_rung_out() {
    for tail in [Tail::Unbounded, Tail::Unknown] {
        let mut ring = RingOut::new(Latency::ZERO, tail);
        for _ in 0..1_000 {
            assert!(!ring.count_block(true, Samples::new(1 << 20)), "{tail:?}");
        }
    }
}

#[test]
fn a_shorter_tail_and_a_tail_after_an_unbounded_one_count_again() {
    let mut ring = finite_ring_out(1_000);
    assert!(!ring.count_block(true, BLOCK));
    assert!(!ring.count_block(true, BLOCK));
    ring.set_tail(Tail::Finite(Samples::new(100)));
    assert!(
        !ring.count_block(true, BLOCK),
        "the block at whose end it was asked"
    );
    assert!(!ring.count_block(true, BLOCK), "64 frames of 100");
    assert!(ring.count_block(true, BLOCK));
    ring.set_tail(Tail::Unbounded);
    assert!(!ring.count_block(true, BLOCK));
    ring.set_tail(Tail::Finite(Samples::new(10)));
    assert!(!ring.count_block(true, BLOCK), "thawed");
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn a_longer_tail_counts_again_and_an_equal_one_does_not() {
    let mut ring = finite_ring_out(100);
    assert!(!ring.count_block(true, BLOCK));
    ring.set_tail(Tail::Finite(Samples::new(128)));
    assert!(
        !ring.count_block(true, BLOCK),
        "the block at whose end it was asked"
    );
    ring.set_tail(Tail::Finite(Samples::new(128)));
    assert!(!ring.count_block(true, BLOCK), "64 frames of 128");
    ring.set_tail(Tail::Finite(Samples::new(128)));
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn a_count_that_would_overflow_saturates() {
    let mut ring = finite_ring_out(usize::MAX);
    assert!(!ring.count_block(true, Samples::new(usize::MAX - 1)));
    assert!(ring.count_block(true, Samples::new(usize::MAX - 1)));
}

fn latency(frames: usize) -> Latency {
    Latency::new(Samples::new(frames)).expect("a short latency")
}

#[test]
fn the_latency_is_waited_for_before_the_tail() {
    let mut ring = RingOut::new(latency(100), Tail::Finite(Samples::new(50)));
    for _ in 0..149 {
        assert!(!ring.count_block(true, Samples::new(1)));
    }
    assert!(ring.count_block(true, Samples::new(1)), "150 frames");
}

#[test]
fn no_tail_still_waits_for_the_latency() {
    let mut ring = RingOut::new(latency(100), Tail::None);
    assert!(!ring.count_block(true, BLOCK), "64 frames of 100");
    assert!(ring.count_block(true, BLOCK));
    assert!(!ring.count_block(false, BLOCK));
    assert!(!ring.count_block(true, BLOCK), "counted anew");
}

#[test]
fn a_shorter_tail_counts_the_latency_again_too() {
    let mut ring = RingOut::new(latency(64), Tail::Finite(Samples::new(1_000)));
    assert!(!ring.count_block(true, BLOCK));
    ring.set_tail(Tail::None);
    assert!(
        !ring.count_block(true, BLOCK),
        "the block at whose end it was asked"
    );
    assert!(ring.count_block(true, BLOCK));
}

#[test]
fn a_latency_and_a_tail_that_overflow_together_saturate() {
    let mut ring = RingOut::new(latency(64), Tail::Finite(Samples::new(usize::MAX)));
    assert!(!ring.count_block(true, Samples::new(usize::MAX - 1)));
    assert!(ring.count_block(true, Samples::new(usize::MAX - 1)));
}
