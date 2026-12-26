# 6.5 Exclusion of a processor

<a id="s6-5"></a>

This page answers how two threads are kept out of one node or one buffer. If two ever met, the second would panic with a
message that names the fault, and would not wait.

<a id="r115"></a>**R115.** A node's processor shall be shared across pool threads through an `ExclusiveCell` of
`tutti-graph-pool`, not through a lock or `Processor: Sync`. The cell refuses a second entry by name and never waits.

V1(b) and V1(i) already give each node one `NodeCall` in one task, so at most one participant is inside a processor at a
time; the renderer does not rely on that proof for memory safety.

*Test*
- (`pool`, loom): `two_participants_never_use_the_cell_at_once_and_a_guard_sees_the_last_ones_writes`;
- `an_entry_while_another_participant_is_inside_panics_by_name` (weakening `Release` to `Relaxed` fails the first);
- (unit) `an_entry_inside_another_guard_is_refused_and_a_released_cell_is_free_again`.

<a id="r92"></a>**R92.** Every range of an arena shall be lent through a `SharedBuffer` borrow of `tutti-graph-memory` (shared for readers, exclusive for a writer), and every ring and event list through an `atomic_refcell::AtomicRefCell`; every thread uses the instance through `&Instance`. A
conflicting claim panics by name, which means `verify` is wrong.

*Test*
- (`memory`): `borrow_of_a_mutably_borrowed_piece_panics_by_name`;
- `borrow_mut_of_a_borrowed_piece_panics_by_name`;
- `a_reader_and_a_writer_of_ranges_that_meet_are_never_granted_together` (loom).

That `verify` proves there is no conflict is [T7](../requirements/verifier.md#t7).
