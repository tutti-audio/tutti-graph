//! A value lent to one processor at a time, and had back when it drops.

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    AddError, Declaration, Graph, Io, Node, NodeKey, PrepareContext, PrepareError, Processor,
};
use tutti_graph_controls::{Handoff, ProcessorAlive};

#[test]
fn one_processor_has_the_value_at_a_time() {
    let mut handoff = Handoff::new(7);
    let mut first = handoff.lend(|_| {}).unwrap();
    // Refused before the processor has taken the value, and after.
    assert_eq!(handoff.lend(|_| {}).err(), Some(ProcessorAlive));
    assert_eq!(first.receive(|_| {}, |_, _| {}).copied(), Some(7));
    assert_eq!(handoff.lend(|_| {}).err(), Some(ProcessorAlive));
    drop(first);
    assert!(handoff.lend(|_| {}).is_ok());
}

/// What a processor left in the value is what the next one gets, readied by `begin`; taking it
/// and giving it back allocate and free nothing.
#[test]
fn the_next_processor_gets_the_value_as_left_and_readied() {
    let mut handoff = Handoff::new(vec![1]);
    let mut first = handoff.lend(|values| values.push(2)).unwrap();
    first.receive(|_| {}, |_, _| {}).expect("lent").truncate(1);
    assert_no_alloc(|| drop(first));
    let mut second = handoff.lend(|values| values.push(3)).unwrap();
    let got = assert_no_alloc(|| second.receive(|_| {}, |_, _| {}));
    assert_eq!(got.map(|values| values.as_slice()), Some([1, 3].as_slice()));
}

/// A `begin` that panics leaves the value where it was: the node can be added again. The graph
/// catches the panic and gives the node back, to be added again.
#[test]
fn a_node_whose_begin_panicked_can_be_added_again() {
    struct HandoffNode {
        value: Handoff<Vec<u32>>,
        begin_fails: bool,
    }
    struct SilentProcessor;
    impl Node<f32> for HandoffNode {
        fn prepare(
            &mut self,
            _: &mut PrepareContext<'_>,
        ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
            let fails = std::mem::take(&mut self.begin_fails);
            self.value
                .lend(|_| assert!(!fails, "begin fails, once"))
                .map_err(PrepareError::failed)?;
            Ok((Declaration::new(), Box::new(SilentProcessor)))
        }
    }
    impl Processor<f32> for SilentProcessor {
        fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    }

    let mut graph = Graph::<f32>::builder().workers(0).build().unwrap().graph;
    let node = HandoffNode {
        value: Handoff::new(vec![1, 2, 3]),
        begin_fails: true,
    };
    let first = graph.add(NodeKey::new(1), node).unwrap_err();
    assert!(matches!(
        first,
        AddError::Prepare(PrepareError::Panicked, _)
    ));
    if let Err(second) = graph.add(NodeKey::new(1), first.into_node()) {
        let AddError::Prepare(error, _) = second else {
            panic!("{second:?}");
        };
        panic!("the node can never be added again: {:?}", error);
    }
}
