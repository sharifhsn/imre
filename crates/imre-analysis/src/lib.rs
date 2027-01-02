//! Whole-program, representation-independent dataflow.
#![forbid(unsafe_code)]

mod bindings;
mod calls;
mod effects;
pub use effects::{EffectIter, Effects};
mod classes;
mod descriptor;
mod properties;
pub use descriptor::FunctionView;
pub use properties::{Properties, Property, PropertyInfo, PropertyMember, PropertySource};
mod reflection;
mod returned;
pub use reflection::{ClassShape, ClassTest, Implicit, Metadata};
mod constraint;
mod relations;
pub use classes::{Hierarchy, Resolution};
mod domain;
pub use calls::*;

pub use domain::*;
mod stream;
pub use stream::*;
mod span;
pub use span::*;
mod real;
pub use real::Real;
mod interval;
pub use interval::*;
mod exports;
mod facts;
pub use facts::*;
mod frequency;
mod induction;
mod lifetime;
mod local;
pub use local::LocalEffects;
pub mod loops;
mod presence;
mod regions;
pub use regions::RecordRegion;
mod replay;
mod safety;
pub use replay::{KeyPart, Replay};
mod updates;
pub use lifetime::Exposure;
mod solver;
pub use solver::{analyze, analyze_verified};
