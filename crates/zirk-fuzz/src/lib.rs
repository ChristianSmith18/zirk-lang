//! Differential testing of generated Zirk programs: a developer tool.
//!
//! [`generate`](generate::generate) builds a program from a seed,
//! [`engines`] runs it in the interpreter and in default and release builds
//! under external limits, [`compare`] looks for disagreements, [`reduce`]
//! shrinks a finding, and [`faults`] plants known faults to show that the
//! comparison sees them.

pub mod campaign;
pub mod child;
pub mod compare;
pub mod defects;
pub mod engines;
pub mod faults;
pub mod generate;
pub mod process;
pub mod program;
pub mod reduce;
pub mod rng;
