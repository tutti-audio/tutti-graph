//! The pair that tells what the audio thread runs, with the numbers a caller may choose.

use tutti_graph_node::{Running, running_gauge};
use tutti_rt_seqlock::Generation;
use tutti_units::Frame;

/// What is read after each of `sets`, each noted on a frame 100 later than the one before.
fn read_after_each(sets: &[u32]) -> Vec<(u32, u64)> {
    let (mut writer, reader) = running_gauge();
    let mut frame = 0;
    let read = |generation: &u32| {
        frame += 100;
        writer.set(Generation::new(*generation), Frame::new(frame));
        let Running { generation, since } = reader.get();
        assert_eq!(writer.generation(), generation);
        (generation.get(), since.get())
    };
    sets.iter().map(read).collect()
}

#[test]
fn the_first_number_is_noted_whatever_it_is() {
    for first in [0, 1, 1 << 31, u32::MAX] {
        assert_eq!(read_after_each(&[first]), [(first, 100)]);
    }
}

#[test]
fn a_later_number_is_noted_also_where_they_wrap() {
    let read = read_after_each(&[u32::MAX - 1, u32::MAX, 0, 0, 1]);
    let first_frames = [
        (u32::MAX - 1, 100),
        (u32::MAX, 200),
        (0, 300),
        (0, 300),
        (1, 500),
    ];
    assert_eq!(read, first_frames);
}

#[test]
fn an_older_number_changes_nothing() {
    assert_eq!(read_after_each(&[5, 3]), [(5, 100), (5, 100)]);
}
