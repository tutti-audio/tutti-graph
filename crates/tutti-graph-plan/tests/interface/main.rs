//! The compiler: every graph it is given compiles to a plan the verifier accepts, and its strategies
//! make the tasks, edges, priorities and offsets they state.

mod compile;
mod draining;
mod event_memory;
mod in_place;
mod readings;
mod releases;
mod strategies;
mod support;
mod weights;
