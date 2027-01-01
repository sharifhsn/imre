use crate::{Choices, Fact, Kind, Site};
use imre_ir::{BlockId, Class, EdgeId, Func, Policy, Problem, Program, Symbol, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Abstract memory. All writes to an aliased location feed one cell.
/// Fields are logical slots shared by all instances of a class. Collections
/// keep allocation-site precision, including distinct tuple components.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    Global(imre_ir::File, Symbol),
    Registered(Symbol),
    Default(Func, Symbol),
    Field(Class, Symbol),
    Element(Site),
    Component(Site, u32),
    Key(Site),
    Length(Site),
    /// Cursors keep their source alive independently of item provenance.
    IteratorSource(Site),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Observation {
    Read(Place),
    Write(Place),
    Delete(Place),
    Identity(Site),
    DynamicRead(Site),
    DynamicWrite(Site),
    Escape(Site),
    Allocate(Site),
    Raise,
    Suspend,
    External,
    Opaque,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Input {
    Value(Value),
    Receiver,
    Instance,
    Default(Symbol),
}

/// Python call binding happens once, in semantic space. Later stages use
/// the same ordering for ABI constraints, effect projection and emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub callee: Func,
    pub inputs: Vec<Input>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub values: Vec<Fact>,
    pub blocks: Vec<bool>,
    pub edges: Vec<bool>,
    pub result: Fact,
    pub effects: crate::Effects,
    pub calls: BTreeMap<Value, Vec<Call>>,
}

impl Frame {
    pub fn reachable(&self) -> bool {
        self.blocks[0]
    }
    pub fn fact(&self, value: Value) -> &Fact {
        &self.values[value.index()]
    }
    pub fn live(&self, b: BlockId) -> bool {
        self.blocks[b.index()]
    }
    pub fn taken(&self, e: EdgeId) -> bool {
        self.edges[e.index()]
    }
    pub fn may_write(&self, slot: Place) -> bool {
        self.effects.contains(&Observation::Opaque)
            || self.effects.contains(&Observation::Write(slot))
            || self.effects.contains(&Observation::Delete(slot))
    }
}

#[derive(Debug, Default, Clone)]
pub struct Statistics {
    pub transfers: usize,
    pub changes: usize,
    pub subscriptions: usize,
    pub widenings: usize,
    pub peak_queue: usize,
}

#[derive(Debug, Clone)]
pub struct Analysis {
    pub calls: crate::CallGraph,
    pub policy: Policy,
    pub frames: Vec<Frame>,
    pub memory: BTreeMap<Place, Fact>,
    pub exposure: BTreeMap<Site, crate::Exposure>,
    /// All possible reads occur after successful initialization.
    pub initialized: BTreeSet<Place>,
    pub issues: Vec<Problem>,
    pub stats: Statistics,
}

impl Analysis {
    pub(crate) fn new(p: &Program, policy: Policy) -> Self {
        let frames = p
            .functions
            .iter()
            .map(|fun| Frame {
                values: vec![Fact::default(); fun.body.values().len()],
                blocks: vec![false; fun.body.blocks().len()],
                edges: vec![false; fun.body.edges().len()],
                result: Fact::default(),
                effects: crate::Effects::default(),
                calls: BTreeMap::new(),
            })
            .collect();
        Self {
            policy,
            calls: crate::CallGraph::default(),
            frames,
            memory: BTreeMap::new(),
            exposure: BTreeMap::new(),
            initialized: BTreeSet::new(),
            issues: vec![],
            stats: Statistics::default(),
        }
    }

    pub fn frame(&self, f: Func) -> &Frame {
        &self.frames[f.index()]
    }
    pub fn value(&self, s: Site) -> &Fact {
        self.frame(s.function).fact(s.value)
    }
    pub fn slot(&self, place: Place) -> Fact {
        self.memory.get(&place).cloned().unwrap_or_default()
    }

    pub fn elements(&self, sites: &Choices<Site>) -> Fact {
        let Some(all) = sites.as_slice() else {
            return Fact::unknown();
        };
        let mut result = Fact::default();
        for &site in all {
            result.join(&self.slot(Place::Element(site)), false, self.policy.wrap());
        }
        result
    }
}

/// Lookup in a statically known single-inheritance chain. Ambiguity or a
/// cycle yields no direct target. Multiple inheritance needs C3 resolution.
pub fn method(p: &Program, mut class: Class, name: Symbol) -> Option<Func> {
    for _ in 0..p.classes.len() {
        let def = p.class(class);
        if let Some(&(_, f)) = def.methods.iter().rev().find(|(k, _)| *k == name) {
            return Some(f);
        }
        let &[base] = def.bases.as_slice() else {
            return None;
        };
        class = base;
    }
    None
}

pub fn method_owner(p: &Program, callee: Func) -> Option<Class> {
    p.classes
        .iter()
        .position(|c| c.methods.iter().any(|&(_, f)| f == callee))
        .map(Class::at)
}

pub(crate) fn alternatives(f: &Fact) -> &[Kind] {
    f.kinds.as_slice().unwrap_or_default()
}
