use crate::{Choices, Fact, Kind, Site};
use imre_ir::{BlockId, Class, EdgeId, Func, Policy, Problem, Program, Symbol, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A field can be an immutable system constant or a positional
/// projection from all the receiver's possible struct sequences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Projection {
    Constant(imre_ir::Constant),
    Element(u32),
}

/// Successful native sequence operations. Tuple projections are stable
/// only while all relevant bounds are exact. Unknown list counts remain
/// independent of the representation of their elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Section {
    Span { contiguous: bool },
    List,
    Arguments,
    Tuple(Box<[u32]>),
    Replace,
    Delete,
    InvalidStep,
}

/// Abstract memory. All writes to an aliased location feed one cell.
/// Fields are logical slots shared by all instances of a class. Collections
/// keep allocation-site precision, including distinct tuple components.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// Immutable implicit input to the current activation.
    HandledError,
    /// Layout of the optional, per-exception StopIteration.value payload.
    /// Created only by a live read. Never a shared runtime value.
    StopValue,
    /// Demanded terminal channel of a single adapter allocation. Different
    /// adapters need not agree on a completion type.
    Completed(Site),
    /// The output stream and the completion value have different types.
    /// All call sites for one native version share its stream contract.
    Yielded(Func),
    Sent(Func),
    Global(imre_ir::File, Symbol),
    Registered(Symbol),
    Default(Func, Symbol),
    Capture(Func, Symbol),
    Cell(Site),
    Field(Class, Symbol),
    /// A key in an exact Python function, indexed by lexical definition.
    /// Repeated definitions share a layout but never share storage.
    FunctionField(Func, Symbol),
    ClassMember(Class, Symbol),
    Accessor(crate::Property, imre_ir::Accessor),
    PropertyName(crate::Property),
    Element(Site),
    Component(Site, u32),
    Key(Site),
    Length(Site),
    /// Cursors keep their source alive independently of item provenance.
    IteratorSource(Site),
    /// Immutable payload captured by an intrinsic bound method. Keep this
    /// distinct from the identity of its receiver and the call result.
    Receiver(Site),
    Callback(Site),
    Lane(Site, u32),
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
    Advance(Site),
    Raise,
    /// A bare next, generator method, or arbitrary user raise can deliver
    /// StopIteration. A consumer may need a selective exception boundary.
    RaiseStop,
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
    Varargs,
    Kwargs,
}

/// Only calls to variadic signatures need an extra row. An implicit
/// receiver can itself be the first collected positional argument.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Rest {
    pub positional: Vec<Input>,
    pub keywords: Vec<(Symbol, Value)>,
}

/// Python call binding happens once, in semantic space. Later stages use
/// the same ordering for ABI constraints, effect projection and emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// Source-level alternative selecting this binding. Several bound
    /// receivers can share one declaration or even one implementation.
    pub target: Kind,
    pub callee: Func,
    pub inputs: Vec<Input>,
    pub rest: Option<Box<Rest>>,
}
impl Call {
    pub fn positional(&self) -> &[Input] {
        self.rest.as_ref().map_or(&[], |r| r.positional.as_slice())
    }
    pub fn keywords(&self) -> &[(Symbol, Value)] {
        self.rest.as_ref().map_or(&[], |r| r.keywords.as_slice())
    }
}

/// Inactive functions keep a header only. Materialize their dense rows
/// once, when the entry becomes reachable, before binding its parameters.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub(crate) at_most_once: Vec<bool>,
    /// Structural aliases in this activation. Computed only for live
    /// functions. Refinements still belong to individual SSA rows.
    origins: Box<[Value]>,
    pub(crate) returned: Option<crate::returned::Returned>,
    pub values: Vec<Fact>,
    pub blocks: Vec<bool>,
    pub edges: Vec<bool>,
    pub result: Fact,
    pub effects: crate::Effects,
    pub calls: BTreeMap<Value, Vec<Call>>,
    /// Lazy calls execute their bodies at consumption. Each step can
    /// also resume nested producers through an iterator adapter.
    pub resumes: BTreeMap<Value, BTreeSet<Func>>,
    pub suspensions: Box<[imre_ir::Suspension]>,
    /// Native call results before joining with other target alternatives.
    /// Only polymorphic calls need a row.
    pub native_results: BTreeMap<(Value, imre_ir::Builtin), Fact>,
}

impl Frame {
    /// Bodies that may run at this instruction. Calling a generator
    /// binds its inputs. The first execution is at a consuming instruction,
    /// which can also advance producers nested inside adapters.
    pub fn executions<'a>(&'a self, p: &'a Program, at: Value) -> impl Iterator<Item = Func> + 'a {
        self.calls
            .get(&at)
            .into_iter()
            .flatten()
            .filter_map(|c| (!p.function(c.callee).body.is_generator()).then_some(c.callee))
            .chain(self.resumes.get(&at).into_iter().flatten().copied())
    }

    pub fn can_raise_stop(&self) -> bool {
        self.effects.contains(&Observation::RaiseStop)
            || self.effects.contains(&Observation::Opaque)
    }
    pub fn observes_handler(&self) -> bool {
        self.effects
            .contains(&Observation::Read(Place::HandledError))
    }
    pub(crate) fn allocate(&mut self, body: &imre_ir::Body) {
        debug_assert!(self.blocks.is_empty());
        self.origins = body.origins().into_boxed_slice();
        self.returned = self.find_return(body);
        self.values.resize_with(body.values().len(), Fact::default);
        self.blocks.resize(body.blocks().len(), false);
        self.edges.resize(body.edges().len(), false);
    }
    /// True only for live blocks with at most one visit in the whole program.
    pub fn single_visit(&self, b: BlockId) -> bool {
        self.at_most_once.get(b.index()).copied().unwrap_or(false)
    }
    pub fn reachable(&self) -> bool {
        !self.blocks.is_empty()
    }
    /// Same successful value after checked reads and control joins.
    /// This does not extend to a different load from the same address.
    pub fn origin(&self, value: Value) -> Value {
        self.origins[value.index()]
    }
    /// Numeric equality for already evaluated integers. Equal singleton
    /// values suffice for an index, but do not imply object identity.
    pub fn same_integer(&self, a: Value, b: Value) -> bool {
        self.fact(a).kind().is_some_and(Kind::integer)
            && self.fact(b).kind().is_some_and(Kind::integer)
            && (self.origin(a) == self.origin(b)
                || self
                    .fact(a)
                    .exact_int()
                    .is_some_and(|x| self.fact(b).exact_int() == Some(x)))
    }
    pub fn fact(&self, value: Value) -> &Fact {
        &self.values[value.index()]
    }
    pub fn live(&self, b: BlockId) -> bool {
        self.reachable() && self.blocks[b.index()]
    }
    pub fn taken(&self, e: EdgeId) -> bool {
        self.reachable() && self.edges[e.index()]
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
    /// Additional block transfers in the coarse solve, if replayed.
    pub preliminary_transfers: usize,
    pub bounded_values: usize,
    pub bounded_results: usize,
    pub bounded_elements: usize,
    pub bounded_builders: usize,
    pub changes: usize,
    pub subscriptions: usize,
    pub widenings: usize,
    pub peak_queue: usize,
}

/// A rejected signature has no normal return edge. Preserve the native
/// exception independently of a possible static diagnostic.
#[derive(Debug, Clone)]
pub struct BindingError {
    pub diagnostic: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Analysis {
    pub rejected: BTreeMap<(Site, Kind), BindingError>,
    pub calls: crate::CallGraph,
    pub policy: Policy,
    pub hierarchy: crate::Hierarchy,
    pub deleted: BTreeSet<Place>,
    pub frames: Vec<Frame>,
    /// Mapping allocations whose key order can be observed by a live consumer.
    pub ordered: BTreeSet<Site>,
    pub cursor_classes: BTreeMap<Site, crate::ClassShape>,
    /// Generators whose completion can escape through explicit iteration.
    pub raised_completions: BTreeSet<Func>,
    pub adapters: BTreeMap<Site, crate::Adapter>,
    pub(crate) files: BTreeMap<Site, crate::FileOpen>,
    pub projections: BTreeMap<Site, Projection>,
    pub properties: crate::Properties,
    pub sections: BTreeMap<Site, Section>,
    pub memory: BTreeMap<Place, Fact>,
    /// Candidate keys for wildcard copies from a module without a
    /// literal export sequence. Presence is checked at the statement.
    pub public_names: BTreeMap<imre_ir::File, Vec<imre_ir::Symbol>>,
    /// All observed record allocations, grouped independently of their
    /// physical layout. None for a site means its initializer is not known.
    pub(crate) constructors: crate::classes::Constructors,
    pub field_writers: BTreeMap<Place, BTreeSet<Site>>,
    /// All instructions that can write elements after initial construction.
    pub element_writers: BTreeMap<Site, BTreeSet<Site>>,
    /// Instruction origins of effects that can invalidate replay. Kept
    /// sparse so region queries do not need to re-run the solver.
    pub(crate) barriers: BTreeSet<Site>,
    pub exposure: BTreeMap<Site, crate::Exposure>,
    /// All possible reads occur after successful initialization.
    pub initialized: BTreeSet<Place>,
    /// Definitions proved to execute at most once in this revision.
    pub unique_functions: BTreeSet<Func>,
    /// A reachable operation may distinguish two evaluations of this definition.
    pub observed_functions: BTreeSet<Func>,
    /// Each store in this map initializes its lexical binding once per invocation.
    pub immutable_cells: BTreeMap<Site, Value>,
    /// Resolved import boundaries reached in this revision. Consumers
    /// must discard provisional facts on expansion, including alias and
    /// deletion proofs that depended on the previous set of bodies.
    pub required_modules: BTreeSet<Symbol>,
    /// Precision requests guide context selection. A request never
    /// establishes a fact or permits eliminating a runtime check.
    pub literal_requests: BTreeSet<Site>,
    pub issues: Vec<Problem>,
    pub(crate) issue_sites: Vec<Site>,
    pub stats: Statistics,
}

impl Analysis {
    /// SSA coordinates are exact even for cloned functions and operations
    /// sharing a span. Keep the side column sparse and out of every fact.
    pub fn diagnostics(&self) -> impl Iterator<Item = (Site, &Problem)> {
        debug_assert_eq!(self.issues.len(), self.issue_sites.len());
        self.issue_sites.iter().copied().zip(&self.issues)
    }

    pub(crate) fn new(p: &Program, policy: Policy) -> Self {
        let frames = vec![Frame::default(); p.functions.len()];
        Self {
            policy,
            hierarchy: crate::Hierarchy::new(p),
            deleted: BTreeSet::new(),
            calls: crate::CallGraph::default(),
            frames,
            raised_completions: BTreeSet::new(),
            ordered: BTreeSet::new(),
            cursor_classes: BTreeMap::new(),
            adapters: BTreeMap::new(),
            files: BTreeMap::new(),
            projections: BTreeMap::new(),
            properties: crate::Properties::default(),
            rejected: BTreeMap::new(),
            sections: BTreeMap::new(),
            memory: BTreeMap::new(),
            public_names: BTreeMap::new(),
            constructors: BTreeMap::new(),
            field_writers: BTreeMap::new(),
            element_writers: BTreeMap::new(),
            exposure: BTreeMap::new(),
            barriers: BTreeSet::new(),
            initialized: BTreeSet::new(),
            unique_functions: BTreeSet::new(),
            observed_functions: BTreeSet::new(),
            immutable_cells: BTreeMap::new(),
            required_modules: BTreeSet::new(),
            literal_requests: BTreeSet::new(),
            issues: vec![],
            issue_sites: vec![],
            stats: Statistics::default(),
        }
    }

    /// Unique defaults have static storage. Reentrant definitions need
    /// object identity only when observed, or storage when they carry data.
    pub fn needs_environment(&self, p: &Program, function: Func) -> bool {
        let f = p.versions.definition(function);
        let def = p.function(f);
        !def.captures.is_empty()
            || !self.unique_functions.contains(&f)
                && (!def.defaults.is_empty() || self.observed_functions.contains(&f))
    }

    pub fn singleton(&self, kind: Kind) -> bool {
        match kind {
            Kind::Function(f) => self.unique_functions.contains(&f),
            Kind::Property(id) => self.properties.info(id).unique,
            _ => kind.singleton(),
        }
    }

    pub fn frame(&self, f: Func) -> &Frame {
        &self.frames[f.index()]
    }
    pub fn value(&self, s: Site) -> &Fact {
        if let Some(producer) = s.producer() {
            &self.memory[&Place::Element(producer)]
        } else {
            self.frame(s.function).fact(s.value)
        }
    }
    pub fn export_names<'a>(
        &'a self,
        p: &'a imre_ir::Program,
        file: imre_ir::File,
    ) -> &'a [imre_ir::Symbol] {
        if let Some(names) = &p.star_sources[&file] {
            names
        } else {
            self.public_names.get(&file).map_or(&[], Vec::as_slice)
        }
    }

    pub fn slot(&self, place: Place) -> Fact {
        self.memory.get(&place).cloned().unwrap_or_default()
    }

    /// A generator can already have been exhausted through an alias.
    /// Only the drive that finishes its body sees the return payload.
    /// Normal iterators and subsequent drives complete with None.
    pub fn completion(&self, cursor: &Fact) -> Fact {
        let Some(roots) = cursor.sites.as_slice() else {
            return Fact::unknown();
        };
        let mut result = Fact::of(Kind::None);
        for root in roots {
            if let Some(&crate::Adapter::Generator(f)) = self.adapters.get(root) {
                result.join(&self.frame(f).result, false, self.policy.wrap());
            } else if let Some(value) = self.memory.get(&Place::Completed(*root)) {
                result.join(value, false, self.policy.wrap());
            }
        }
        result
    }

    /// Bounds that hold at every use of this list. Never base a physical
    /// access on a partial answer from the subscribing solver. A missing
    /// allocation, unknown effect or possible resize defeats this proof.
    pub fn stable_length(&self, source: &Fact) -> Option<crate::Interval> {
        match source.kind()? {
            Kind::Tuple(n) => Some(crate::Interval::point(i64::from(n))),
            Kind::List => {
                let roots = source.sites.as_slice()?;
                if roots.is_empty() {
                    return None;
                }
                let mut answer = None;
                for &root in roots {
                    let info = self.exposure.get(&root)?;
                    if info.resized || info.unknown || self.value(root).kind() != Some(Kind::List) {
                        return None;
                    }
                    let n = self.memory.get(&Place::Length(root))?.length_bounds()?;
                    answer =
                        Some(answer.map_or(n, |acc: crate::Interval| acc.union(n, false, false)));
                }
                answer
            }
            _ => None,
        }
    }

    /// Stored payloads. Mapping iteration yields keys instead.
    pub fn elements(&self, sites: &Choices<Site>) -> Fact {
        read_sites(sites, self.policy.wrap(), |s| self.slot(Place::Element(s)))
    }

    pub fn items(&self, source: &Fact) -> Fact {
        source.items_with(self.policy.wrap(), |place| self.slot(place))
    }
}

pub(crate) fn read_sites(
    sites: &Choices<Site>,
    wrap: bool,
    mut read: impl FnMut(Site) -> Fact,
) -> Fact {
    let Some(all) = sites.as_slice() else {
        return Fact::unknown();
    };
    let mut result = Fact::default();
    for &site in all {
        result.join(&read(site), false, wrap);
    }
    result
}

impl Fact {
    pub(crate) fn length_bounds(&self) -> Option<crate::Interval> {
        if self.kind() != Some(Kind::Int) {
            return None;
        }
        let lo = self.interval.min.unwrap_or(0).max(0);
        let hi = self.interval.max.unwrap_or(i64::MAX);
        (lo <= hi).then(|| crate::Interval::new(lo, hi))
    }

    /// The structural iteration rule is the same for a subscribing
    /// fixed-point query and a consumer of the final solution. Immutable
    /// spans have an item type even when no allocation site exists.
    pub(crate) fn items_with(&self, wrap: bool, mut read: impl FnMut(Place) -> Fact) -> Fact {
        let Some(kinds) = self.kinds.as_slice() else {
            return Fact::unknown();
        };
        let mut result = Fact::default();
        let mut stored = false;
        for &kind in kinds {
            let item = match kind {
                Kind::Handle(imre_ir::native::Handle::Children(c)) => Fact {
                    sites: self.sites.clone(),
                    ..Fact::of(Kind::Handle(imre_ir::native::Handle::Family(c)))
                },
                Kind::Handle(imre_ir::native::Handle::Items(c)) => {
                    self.syntax_values(c, imre_ir::syntax::Domain::list_item(), wrap)
                }
                Kind::Handle(imre_ir::native::Handle::Names) => Fact::syntax_name(),
                Kind::Argv | Kind::Str => Fact::of(Kind::Str),
                Kind::Bytes => Fact::octet(),
                Kind::Dict => read_sites(&self.sites, wrap, |s| read(Place::Key(s))),
                _ if stored => continue,
                _ => {
                    stored = true;
                    read_sites(&self.sites, wrap, |s| read(Place::Element(s)))
                }
            };
            result.join(&item, false, wrap);
        }
        result
    }
}

pub(crate) fn alternatives(f: &Fact) -> &[Kind] {
    f.kinds.as_slice().unwrap_or_default()
}

/// Conservative local failure proof. It may become weaker as the solver
/// discovers new alternatives, so an omitted edge is always revisited with
/// its operands. Calls keep their handler even without a local raise effect.
pub fn may_unwind(op: imre_ir::Op, first: Option<&Fact>) -> bool {
    use imre_ir::Op;
    match op {
        Op::ReadLocal(_) | Op::ReadName(_) => first.is_none_or(|x| x.has(Kind::Unbound)),
        Op::Truth => !first.and_then(|x| x.kinds.as_slice()).is_some_and(|kinds| {
            !kinds.is_empty()
                && kinds.iter().all(|k| {
                    matches!(
                        k,
                        Kind::Int | Kind::Bool | Kind::Float | Kind::None | Kind::Exception
                    )
                })
        }),
        Op::StoreGlobal(_) => false,
        _ => op.fallible(),
    }
}

impl Fact {
    /// Projection results share the arena's lifetime. The scalar arms
    /// are native values. No allocation site is created for a field.
    pub fn syntax_values(&self, base: Class, domain: imre_ir::syntax::Domain, wrap: bool) -> Self {
        use imre_ir::{native::Handle, syntax::Tag};
        let mut result = Self::default();
        for tag in domain.tags() {
            let item = match tag {
                Tag::Missing => continue,
                Tag::None => Self::of(Kind::None),
                Tag::Ellipsis => Self::of(Kind::Ellipsis),
                Tag::Bool => Self::boolean(None),
                Tag::Float => Self::of(Kind::Float),
                Tag::Imaginary => Self::of(Kind::Complex),
                Tag::Integer => Self::int(crate::Interval::WORD),
                Tag::Wide => Self::int(crate::Interval::full(wrap)),
                Tag::Text => Self::of(Kind::Str),
                Tag::Bytes => Self::of(Kind::Bytes),
                Tag::Node | Tag::List => Self {
                    sites: self.sites.clone(),
                    ..Self::of(Kind::Handle(if tag == Tag::List {
                        Handle::Items(base)
                    } else {
                        Handle::Family(base)
                    }))
                },
            };
            result.join(&item, false, wrap);
        }
        result
    }
}
