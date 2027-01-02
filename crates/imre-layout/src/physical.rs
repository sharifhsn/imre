use crate::{Layout, Ty, Types, selection::Selector, verify};
use imre_analysis::{Analysis, Call, Kind, Member, Place, Site};
use imre_ir::{Binary, Builtin, Class, Compare, Func, Op, Problem, Program, Symbol, Unary, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// The semantic type and bounds imply this choice.
    Proven,
    /// The explicit signed-width policy supplies the bound.
    AssumedWord,
    /// A narrowing edge or a representation boundary needs a check.
    Checked,
    /// The wide path remains available.
    General,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberPath {
    Word,
    /// Both inputs are words, dividend >= 0 and divisor > 0.
    UnsignedDivision,
    /// The right integer operand cannot convert to either signed zero.
    NonzeroFloatDivision,
    Checked,
    Boolean,
    Float,
    Complex,
    WordRatio,
    WideRatio,
    /// A finite set of operand layouts. Specialize again after projection.
    Alternatives,
    TypeError,
}

/// Capacity is advisory. It may be invalidated by mutation while
/// iterating and never changes the number of visits or stored items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    None,
    Length,
    WordRange,
    DenseRange,
}
impl Hint {
    pub(crate) fn for_source(source: &Layout) -> Self {
        match source {
            Layout::Range(Ty::WORD) => Self::WordRange,
            Layout::List(..) | Layout::Tuple(_) | Layout::Argv => Self::Length,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    /// One checked action per tag of the already evaluated first operand.
    /// The branch result is joined into the outer instruction's type.
    Dispatch(Box<[Inst]>),
    MissingAttribute(Symbol),
    NotCallable(&'static str),
    Rejected(Kind),
    Parameter,
    Token,
    Metadata(imre_analysis::Metadata),
    Constant(imre_ir::Constant),
    Flag(bool),
    Integer(Symbol),
    Float(Symbol),
    Imaginary(Symbol),
    ComplexPart {
        imaginary: bool,
    },
    Text(Symbol),
    Bytes(imre_ir::Blob),
    Format(imre_ir::Presentation),
    Require(imre_ir::Contract),
    Output,
    JoinSpan,
    RepeatSpan,
    Argv,
    Local(Symbol),
    Fallback,
    Loaded(Symbol),
    DefineClass(Class),
    FileClosed,
    HandleField(imre_ir::native::Projection),
    EditField(Symbol),
    FunctionAttribute(imre_analysis::FunctionView),
    /// Dictionary key or mutable docstring on a resolved function.
    FunctionField(Func),
    MakeProperty(imre_analysis::Property),
    PropertyMember(imre_analysis::PropertyMember),
    PropertyAccess {
        owner: Class,
        slot: Place,
        field: imre_ir::Accessor,
    },
    Lookup {
        name: Symbol,
        candidates: Box<[Place]>,
    },
    ImportAll(Symbol),
    Import {
        module: Symbol,
        conditional: bool,
    },
    Load(Place),
    Store(Place),
    Delete(Place),
    /// A builtin fallback keeps the complete callable identity.
    Forward,
    /// Bind a method by carrying the receiver as its payload.
    Receiver,
    Function(Func),
    Cell,
    Capture(Place),
    ReadCell,
    StoreCell,
    DeleteCell,
    New(Class, Option<Call>),
    Direct(Call),
    Native(Builtin),
    MakeError(Kind),
    /// Finite binary64, truncated toward zero within the signed word domain.
    Truncate,
    Member(Member),
    Unary(Unary),
    Binary(Binary, NumberPath),
    Compare(Compare),
    Magnitude(Compare),
    Truth,
    Handles,
    Exception,
    Traceback,
    EndHandler,
    CheckDispatch,
    CheckPattern,
    Render(imre_ir::RenderId),
    OperandError(imre_ir::Operator),
    ActiveError,
    StopValue,
    Sent,
    Matches(imre_ir::Alternative),
    FitsIndex(u32),
    Tuple,
    List,
    ListBuilder(Hint),
    Sequence(imre_analysis::ListOp),
    Set,
    Dict,
    Index(Bounds),
    TupleBoundsError,
    Section(Box<imre_analysis::Section>),
    SetIndex(Bounds),
    Unpack {
        arity: u32,
        exact: bool,
    },
    Project(u32),
    Iterator,
    ReuseIterator,
    Advance,
    Delegate(imre_ir::Resume),
    CloseDelegate,
    Completion,
    Ready,
    Item,
}

#[derive(Debug, Clone)]
pub struct Inst {
    pub ty: Ty,
    pub action: Action,
    pub evidence: Evidence,
    pub allocation: crate::Allocation,
}

impl Inst {
    /// Dispatch is flat. Every leaf has its own binding and result ABI.
    pub fn leaves(&self) -> &[Inst] {
        match &self.action {
            Action::Dispatch(arms) => arms,
            _ => std::slice::from_ref(self),
        }
    }
}

#[derive(Debug)]
pub struct BodyPlan {
    pub values: Vec<Option<Inst>>,
    pub result: Ty,
}

impl BodyPlan {
    pub fn inst(&self, v: Value) -> &Inst {
        self.values[v.index()].as_ref().expect("unplanned value")
    }
    pub fn ty(&self, v: Value) -> Ty {
        self.inst(v).ty
    }
}

/// A generator has a factory result and three distinct channels. Its
/// frame owns initial arguments plus values crossing a suspension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratorPlan {
    /// A fresh iterator which needs finalization on exceptional exit.
    pub owned_cursor: Option<Value>,
    pub item: Ty,
    pub sent: Ty,
    pub completion: Ty,
    pub fields: Box<[Value]>,
}

impl GeneratorPlan {
    pub(super) fn fields(body: &imre_ir::Body, points: &[imre_ir::Suspension]) -> Box<[Value]> {
        let mut fields = body.params(imre_ir::Body::ENTRY).to_vec();
        for point in points {
            fields.extend_from_slice(&point.saved);
        }
        fields.sort_unstable();
        fields.dedup();
        fields.into_boxed_slice()
    }
}

/// Semantic IDs also index the physical arrays. New physical control flow
/// may be introduced when expanding a checked action or a conversion.
#[derive(Debug)]
pub struct Plan<'a> {
    pub program: &'a Program,
    pub analysis: &'a Analysis,
    pub types: Types,
    pub bodies: Vec<Option<BodyPlan>>,
    pub slots: BTreeMap<Place, Ty>,
    pub stop_value: Option<Ty>,
    pub buffers: BTreeMap<Site, crate::Buffer>,
    pub regions: BTreeMap<Class, crate::Region>,
    pub reuse: BTreeMap<crate::ReuseSite, crate::Reuse>,
    pub generators: BTreeMap<Func, GeneratorPlan>,
    pub store_choices: BTreeMap<Site, crate::StoreChoice>,
}

/// The hidden environment argument is independent of Python call binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Function,
    Bound,
    Protocol(Place),
}

impl Plan<'_> {
    /// Typed adapter paths are demanded only for expressions that observe
    /// a nonempty result. Native generators use the resume ABI if direct,
    /// and store into the outer consumer's slot if below an adapter.
    pub fn terminal_paths(&self) -> std::collections::BTreeSet<(Ty, Ty)> {
        let mut pending = vec![];
        for &f in self.generators.keys() {
            let body = &self.program.function(f).body;
            let plan = self.body(f);
            for (i, inst) in plan.values.iter().enumerate() {
                let Some(Inst {
                    action: Action::Delegate(imre_ir::Resume::Send),
                    ty,
                    ..
                }) = inst
                else {
                    continue;
                };
                let Layout::Step { completion, .. } = self.types.get(*ty) else {
                    continue;
                };
                if *completion != Ty::NONE {
                    let source = plan.ty(body.args(Value::at(i))[0]);
                    if !matches!(
                        self.types.get(source),
                        Layout::Iterator {
                            source: crate::Traversal::Generator(_),
                            ..
                        }
                    ) {
                        pending.push((source, *completion));
                    }
                }
            }
        }
        let mut paths = std::collections::BTreeSet::new();
        while let Some((ty, dst)) = pending.pop() {
            let Layout::Iterator { source, .. } = self.types.get(ty) else {
                continue;
            };
            if !matches!(source, crate::Traversal::Sequence(_))
                && paths.insert((ty, dst))
                && !matches!(
                    source,
                    crate::Traversal::Map {
                        strict: Some(true),
                        ..
                    }
                )
            {
                pending.extend(source.inputs().iter().map(|&part| (part, dst)));
            }
        }
        paths
    }

    pub fn environment(&self, f: Func) -> Option<Ty> {
        let f = self.program.versions.definition(f);
        self.types
            .direct_env
            .get(&f)
            .copied()
            .or_else(|| self.types.lookup(&Layout::Environment(f)))
    }

    pub fn direct_environment(&self, f: Func) -> bool {
        self.types
            .direct_env
            .contains_key(&self.program.versions.definition(f))
    }

    pub fn context(&self, call: &Call, receiver: Ty) -> Result<Option<Context>, String> {
        let Some(env) = self.environment(call.callee) else {
            return Ok(None);
        };
        let f = self.program.versions.definition(call.callee);
        let expected = Layout::Target(Kind::Function(f), env);
        match call.target {
            Kind::Function(source) | Kind::StaticMethod(source) | Kind::BoundClass(source, _)
                if source == f && *self.types.get(receiver) == Layout::Target(call.target, env) =>
            {
                Ok(Some(Context::Function))
            }
            Kind::Method(source, _)
                if source == f
                    && matches!(self.types.get(self.types.payload(receiver)),Layout::Bound{env: actual,..} if env==*actual) =>
            {
                Ok(Some(Context::Bound))
            }
            Kind::Record(c) | Kind::Class(c) => {
                let name = if matches!(call.target, Kind::Record(_)) {
                    "__call__"
                } else {
                    "__init__"
                };
                let imre_analysis::Resolution::Fixed(slot) =
                    self.analysis.special(self.program, c, name)
                else {
                    return Err(format!("unstable environment for {name}"));
                };
                if self
                    .slots
                    .get(&slot)
                    .is_some_and(|&ty| *self.types.get(ty) == expected)
                {
                    Ok(Some(Context::Protocol(slot)))
                } else {
                    Err(format!("missing environment for {name}"))
                }
            }
            _ => Err("call target has no matching environment".into()),
        }
    }
    pub fn body(&self, f: Func) -> &BodyPlan {
        self.bodies[f.index()].as_ref().expect("unreachable body")
    }
    pub fn slot(&self, key: Place) -> Ty {
        self.slots[&key]
    }
    /// Storage and all reads and writes must agree on the presence bit.
    pub fn needs_flag(&self, key: Place) -> bool {
        !self.analysis.initialized.contains(&key) && !self.analysis.always_bound(self.program, key)
    }
    pub fn uses(&self, ty: Ty) -> bool {
        self.slots.values().any(|&s| s == ty)
            || self
                .bodies
                .iter()
                .flatten()
                .any(|b| b.result == ty || b.values.iter().flatten().any(|v| v.ty == ty))
    }
}

pub fn lower<'a>(p: &'a Program, a: &'a Analysis) -> Result<Plan<'a>, Problem> {
    if let Some(problem) = a.issues.first() {
        return Err(problem.clone());
    }
    let global = |s: String| Problem::new(p.function(Program::ENTRY).file, Default::default(), s);
    let mut select = Selector::new(p, a);
    let mut slots = BTreeMap::new();
    for (&slot, fact) in &a.memory {
        if matches!(
            slot,
            Place::Global(..)
                | Place::ClassMember(..)
                | Place::Field(_, _)
                | Place::Capture(..)
                | Place::Default(..)
                | Place::FunctionField(..)
                | Place::Registered(_)
        ) {
            slots.insert(slot, select.choose(fact).map_err(global)?);
        }
    }
    let mut generators = BTreeMap::new();
    let mut bodies = Vec::with_capacity(p.functions.len());
    let mut budgets = Vec::with_capacity(p.functions.len());
    for (index, frame) in a.frames.iter().enumerate() {
        budgets.push(crate::placement::Budget::default());
        if !frame.reachable() {
            bodies.push(None);
            continue;
        }
        let function = Func::at(index);
        let body = &p.function(function).body;
        let result = if frame.erased_return().is_some() {
            Ty::ERASED
        } else if frame.result.bottom() {
            Ty::NONE
        } else {
            select.choose(&frame.result).map_err(global)?
        };
        let result = if body.is_generator() {
            let (cursor, item) = select.generator(function).map_err(global)?;
            let sent = select
                .choose(&a.slot(Place::Sent(function)))
                .map_err(global)?;
            generators.insert(
                function,
                GeneratorPlan {
                    owned_cursor: a.owned_input_cursor(p, function),
                    item,
                    sent,
                    completion: result,
                    fields: GeneratorPlan::fields(body, &frame.suspensions),
                },
            );
            cursor
        } else {
            result
        };
        let budget = &mut budgets[index];
        let dense = imre_analysis::loops::dense_builders(body, a, function).map_err(global)?;
        let mut values = vec![None; body.values().len()];
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.params(b).iter().chain(body.ops(b)) {
                let site = Site::new(function, v);
                let mut inst = select.instruction(site).map_err(|s| p.at(function, v, s))?;
                if matches!(inst.action, Action::ListBuilder(Hint::WordRange)) && dense.contains(&v)
                {
                    inst.action = Action::ListBuilder(Hint::DenseRange);
                }
                inst.allocation = match inst.action {
                    Action::Function(f)
                        if select.types.lookup(&Layout::Environment(f)).is_some() =>
                    {
                        crate::Allocation::Managed
                    }
                    Action::Cell if matches!(select.types.get(inst.ty), Layout::Cell(_)) => {
                        crate::Allocation::Managed
                    }
                    _ => budget.select(&inst, site, a, &select.types, &slots),
                };
                values[v.index()] = Some(inst);
            }
        }
        bodies.push(Some(BodyPlan { values, result }));
    }
    let mut plan = Plan {
        generators,
        buffers: BTreeMap::new(),
        regions: BTreeMap::new(),
        reuse: BTreeMap::new(),
        store_choices: BTreeMap::new(),
        program: p,
        analysis: a,
        stop_value: a
            .memory
            .get(&Place::StopValue)
            .map(|v| select.choose(v))
            .transpose()
            .map_err(global)?,
        types: select.types,
        bodies,
        slots,
    };
    plan.place_buffers(&mut budgets);
    let regions = a.record_regions(p);
    let keys = imre_analysis::Replay::keys(p, a, &regions);
    plan.place_regions(&mut budgets, regions);
    plan.reuse = crate::reuse::select(&plan, &mut budgets, &keys);
    plan.store_choices = crate::predication::select(&plan);
    verify::check(&plan)?;
    Ok(plan)
}

impl Selector<'_> {
    fn special_method(&mut self, c: Class, op: imre_ir::Protocol) -> Result<Action, String> {
        let imre_analysis::Resolution::Fixed(slot @ Place::ClassMember(_, name)) =
            self.a.protocol(self.p, c, op)
        else {
            return Err(format!(
                "no fixed {op:?} implementation on {}",
                self.p.name(self.p.class(c).name)
            ));
        };
        let Some(Kind::Function(_)) = self.a.slot(slot).kind() else {
            return Err(format!(
                "{} requires descriptor dispatch",
                self.p.name(name)
            ));
        };
        Ok(Action::Lookup {
            name,
            candidates: Box::new([slot]),
        })
    }
    fn attribute(&mut self, c: Class, name: Symbol, instance: bool) -> Result<Action, String> {
        let mut candidates = Vec::new();
        let field = Place::Field(c, name);
        if instance {
            self.direct_member(c, name, Op::Get(name))?;
        }
        if instance && self.a.memory.contains_key(&field) {
            if self.a.initialized.contains(&field) {
                return Ok(Action::Load(field));
            }
            candidates.push(field);
        }
        for slot in self.a.class_path(self.p, c, name) {
            if !self.a.memory.contains_key(&slot) {
                continue;
            };
            if !instance && self.a.has_hook(self.p, slot, "__get__") {
                return Err("class member requires descriptor dispatch".into());
            }
            candidates.push(slot);
        }
        match candidates.as_slice() {
            [] => Ok(Action::MissingAttribute(name)),
            [slot @ Place::Field(..)] => Ok(Action::Load(*slot)),
            _ => Ok(Action::Lookup {
                name,
                candidates: candidates.into_boxed_slice(),
            }),
        }
    }

    fn field(&self, site: Site, n: Symbol) -> Result<Place, String> {
        let body = &self.p.function(site.function).body;
        let receiver = self.a.frame(site.function).fact(body.args(site.value)[0]);
        self.field_for(receiver.without(Kind::None).kind(), body.op(site.value), n)
    }
    fn field_for(&self, receiver: Option<Kind>, op: Op, n: Symbol) -> Result<Place, String> {
        match receiver {
            Some(Kind::Record(class)) => {
                self.direct_member(class, n, op)?;
                Ok(Place::Field(class, n))
            }
            Some(Kind::Class(c))
                if matches!(
                    self.p.name(n),
                    "__bases__" | "__mro__" | "__dict__" | "__class__"
                ) =>
            {
                Err(format!(
                    "cannot statically replace class metadata for {}",
                    self.p.name(self.p.class(c).name)
                ))
            }
            Some(Kind::Class(c)) => Ok(Place::ClassMember(c, n)),
            Some(Kind::Module(m)) if self.p.modules.contains_key(&m) => {
                Ok(Place::Global(self.p.modules[&m].file, n))
            }
            _ => Err(format!("unresolved field {}", self.p.name(n))),
        }
    }

    fn remove_attribute(&self, receiver: Option<Kind>, name: Symbol) -> Result<Action, String> {
        let key = self.field_for(receiver, Op::Delete(name), name)?;
        Ok(
            if !self.a.memory.contains_key(&key)
                && matches!(key, Place::Field(..) | Place::ClassMember(..))
            {
                // Only storage on the target itself can be deleted. Inherited
                // values and non-data descriptors do not create local fields.
                Action::MissingAttribute(name)
            } else {
                Action::Delete(key)
            },
        )
    }

    fn binding(&self, site: Site, kind: Kind) -> Result<Option<Call>, String> {
        let frame = self.a.frame(site.function);
        let mut calls = frame
            .calls
            .get(&site.value)
            .into_iter()
            .flatten()
            .filter(|call| call.target == kind);
        let first = calls.next().cloned();
        if calls.next().is_some() {
            return Err("ambiguous implementation for one target".into());
        }
        Ok(first)
    }

    fn call_action(&self, site: Site, kind: Kind) -> Result<Action, String> {
        let body = &self.p.function(site.function).body;
        if self.a.rejected.contains_key(&(site, kind)) {
            return Ok(Action::Rejected(kind));
        }
        if matches!(
            kind,
            Kind::Native(Builtin::Property) | Kind::PropertyEditor(..)
        ) {
            let Some(Kind::Property(id)) = self.a.value(site).kind() else {
                return Err("unstable property construction".into());
            };
            return Ok(Action::MakeProperty(id));
        }
        if let Some(name) = kind.noncallable() {
            return Ok(Action::NotCallable(name));
        }
        Ok(match kind {
            Kind::Record(c) => {
                let imre_analysis::Resolution::Fixed(slot) = self.a.special(self.p, c, "__call__")
                else {
                    return Err("callable object has no stable __call__".into());
                };
                let call = self
                    .binding(site, kind)?
                    .ok_or("missing call protocol binding")?;
                if self.a.slot(slot).kind()
                    != Some(Kind::Function(self.p.versions.definition(call.callee)))
                {
                    return Err("call protocol requires descriptor dispatch".into());
                }
                Action::Direct(call)
            }
            Kind::Function(_) | Kind::StaticMethod(_) | Kind::BoundClass(..) | Kind::Method(..) => {
                Action::Direct(self.binding(site, kind)?.ok_or("missing call binding")?)
            }
            Kind::Class(c) if self.a.hierarchy.is_exception(kind) => {
                self.ordinary(
                    c,
                    &[
                        "__new__",
                        "__init__",
                        "__del__",
                        "__str__",
                        "__getattribute__",
                        "__eq__",
                    ],
                )?;
                Action::MakeError(kind)
            }
            Kind::Native(Builtin::Error(_)) => Action::MakeError(kind),
            Kind::Class(c) => {
                self.construct(c)?;
                Action::New(c, self.binding(site, kind)?)
            }
            Kind::Native(Builtin::Zip | Builtin::Enumerate) => Action::Iterator,
            Kind::Native(Builtin::Iter)
                if body.args(site.value).len() == 2 && body.op(site.value) == Op::Call =>
            {
                if self
                    .a
                    .frame(site.function)
                    .fact(body.args(site.value)[1])
                    .kind()
                    == Some(Kind::Iterator)
                {
                    Action::ReuseIterator
                } else {
                    Action::Iterator
                }
            }
            Kind::Native(b) => Action::Native(b),
            Kind::Member(m) => Action::Member(m),
            _ => return Err(format!("unsupported call target {kind:?}")),
        })
    }

    /// Only the receiver or callable is dispatched here. Ordinary arguments
    /// remain original SSA values, including an alias of the target itself.
    fn dispatch(&mut self, site: Site, operand: Ty, result: Ty, op: Op) -> Result<Action, String> {
        let Layout::Variant(tags) = self.types.get(operand) else {
            return Err("dispatch requires a discriminant".into());
        };
        let tags = tags.clone();
        let mut arms = Vec::with_capacity(tags.len());
        for (kind, _) in tags {
            let mut ty = result;
            let mut allocation = crate::Allocation::None;
            let action = match (op, kind) {
                (Op::Call | Op::CallNamed(_), k) if k.noncallable().is_some() => {
                    self.call_action(site, k)?
                }
                (Op::Call | Op::CallNamed(_), Kind::Member(m @ Member::Span(method))) => {
                    ty = match method.op.result() {
                        imre_analysis::SpanResult::Predicate => Ty::BOOL,
                        imre_analysis::SpanResult::Same => Ty::span_receiver(method),
                        imre_analysis::SpanResult::Parts => {
                            return Err("multiple sequence constructors at one site".into());
                        }
                    };
                    Action::Member(m)
                }
                (Op::Call | Op::CallNamed(_), k) if self.a.hierarchy.is_exception(k) => {
                    ty = Ty::EXCEPTION;
                    self.call_action(site, k)?
                }
                (Op::Call | Op::CallNamed(_), Kind::Native(b)) => {
                    let result = self
                        .a
                        .frame(site.function)
                        .native_results
                        .get(&(site.value, b))
                        .ok_or("missing native alternative")?;
                    if !result.sites.as_slice().is_some_and(<[_]>::is_empty) {
                        return Err("native alternative requires an allocation plan".into());
                    }
                    ty = self.choose(result)?;
                    Action::Native(b)
                }
                (
                    Op::Call | Op::CallNamed(_),
                    Kind::Record(_)
                    | Kind::Function(_)
                    | Kind::StaticMethod(_)
                    | Kind::BoundClass(..)
                    | Kind::Method(..),
                ) => self.call_action(site, kind)?,
                (Op::Call | Op::CallNamed(_), Kind::Class(c)) => {
                    ty = self.types.insert(Layout::Record(c));
                    allocation = crate::Allocation::Managed;
                    self.call_action(site, kind)?
                }
                (Op::Special(hook), Kind::Record(c)) => self.special_method(c, hook)?,
                (Op::Special(hook), Kind::None) => Action::MissingAttribute(
                    hook.members()
                        .iter()
                        .find_map(|name| self.p.names.find(name))
                        .ok_or("missing special name")?,
                ),
                (Op::Set(n) | Op::Delete(n), Kind::Handle(_)) => Action::EditField(n),
                (Op::Get(n), kind)
                    if let Some(projection) = kind.native_projection(self.p, self.p.name(n)) =>
                {
                    Action::HandleField(projection)
                }
                (Op::Get(n), k)
                    if let Some(member) =
                        imre_analysis::PropertyMember::resolve(k, self.p.name(n)) =>
                {
                    Action::PropertyMember(member)
                }
                (Op::Get(n), k)
                    if let Some(view) =
                        imre_analysis::FunctionView::attribute(k, self.p.name(n)) =>
                {
                    Action::FunctionAttribute(view)
                }
                (Op::Get(n) | Op::Set(n) | Op::Delete(n), k)
                    if let Some(f) = imre_analysis::FunctionView::field(k, self.p.name(n)) =>
                {
                    Action::FunctionField(f)
                }
                (Op::Get(n), k) if imre_analysis::FunctionView::missing(k, self.p.name(n)) => {
                    Action::MissingAttribute(n)
                }
                (Op::Get(n), Kind::Exception) if self.p.name(n) == "value" => Action::StopValue,
                (Op::Get(n), Kind::Record(c)) => self.attribute(c, n, true)?,
                (Op::Get(n), Kind::Class(c)) => self.attribute(c, n, false)?,
                (Op::Get(n) | Op::Set(n) | Op::Delete(n), Kind::None) => {
                    Action::MissingAttribute(n)
                }
                (Op::Set(n), _) => Action::Store(self.field_for(Some(kind), op, n)?),
                (Op::Delete(n), _) => self.remove_attribute(Some(kind), n)?,
                _ => return Err(format!("unsupported {op:?} on alternative {kind:?}")),
            };
            arms.push(Inst {
                action,
                ty,
                allocation,
                evidence: Evidence::Checked,
            });
        }
        Ok(Action::Dispatch(arms.into_boxed_slice()))
    }

    fn instruction(&mut self, site: Site) -> Result<Inst, String> {
        let frame = self.a.frame(site.function);
        let owner = self.p.function(site.function).file;
        let body = &self.p.function(site.function).body;
        let op = body.op(site.value);
        let args = body.args(site.value);
        let fact = frame.fact(site.value);
        let ty = if matches!(op, Op::Delegate(_)) {
            let cursor = self.choose(frame.fact(args[0]))?;
            let Layout::Iterator { item, .. } = *self.types.get(cursor) else {
                return Err("delegation requires a cursor".into());
            };
            let completion = self.choose(&self.a.completion(fact))?;
            self.types.insert(Layout::Step { item, completion })
        } else if frame.erased_copy(site.value)
            || (op == Op::Param && self.p.function(site.function).unused_pack(site.value))
        {
            Ty::ERASED
        } else {
            self.choose(fact)?
        };
        let evidence = if self.a.policy.wrap() && ty == Ty::WORD {
            Evidence::AssumedWord
        } else if ty == Ty::INTEGER {
            Evidence::General
        } else if matches!(
            op,
            Op::ReadLocal(_) | Op::ReadName(_) | Op::Get(_) | Op::Index
        ) {
            Evidence::Checked
        } else {
            Evidence::Proven
        };
        if let Op::Get(n) = op
            && let Some(m) = imre_analysis::Metadata::resolve(self.p.name(n), frame.fact(args[0]))
        {
            for &kind in frame.fact(args[0]).kinds.as_slice().unwrap() {
                if let Kind::Record(c) = kind {
                    self.direct_member(c, n, op)?;
                }
            }
            return Ok(Inst {
                ty,
                action: Action::Metadata(m),
                evidence: Evidence::Proven,
                allocation: crate::Allocation::None,
            });
        }
        if matches!(
            op,
            Op::Get(_) | Op::Special(_) | Op::Set(_) | Op::Delete(_) | Op::Call | Op::CallNamed(_)
        ) && frame.fact(args[0]).kind().is_none()
        {
            let operand = self.choose(frame.fact(args[0]))?;
            if matches!(self.types.get(operand), Layout::Variant(_)) {
                return Ok(Inst {
                    ty,
                    action: self.dispatch(site, operand, ty, op)?,
                    evidence: Evidence::Checked,
                    allocation: crate::Allocation::None,
                });
            }
        }
        let action = match op {
            Op::Param => Action::Parameter,
            Op::Int(n) => Action::Integer(n),
            Op::Float(n) => Action::Float(n),
            Op::Imaginary(n) => Action::Imaginary(n),
            Op::Str(n) => Action::Text(n),
            Op::Bytes(id) => Action::Bytes(id),
            Op::Format(mode) => Action::Format(mode),
            Op::Output => Action::Output,
            Op::Require(contract) => Action::Require(contract),
            access @ (Op::Getter(_) | Op::Setter(_) | Op::Deleter(_)) => {
                let (n, part) = imre_ir::Accessor::selected(access).unwrap();
                let Some(Kind::Record(owner)) = frame.fact(args[0]).kind() else {
                    return Err("accessor requires a record".into());
                };
                self.property_action(owner, n, part)?
            }
            Op::Special(_) if matches!(fact.kind(), Some(Kind::Member(Member::File(_)))) => {
                Action::Receiver
            }
            Op::Special(hook) => {
                let Some(Kind::Record(c)) = frame.fact(args[0]).without(Kind::None).kind() else {
                    return Err("special lookup needs a record".into());
                };
                self.special_method(c, hook)?
            }
            Op::JoinText => Action::JoinSpan,
            Op::Bool(b) => Action::Flag(b),
            Op::Function(f) => Action::Function(f),
            Op::Cell(_) => Action::Cell,
            Op::Capture(n) => {
                Action::Capture(Place::Capture(self.p.versions.definition(site.function), n))
            }
            Op::StoreCell => Action::StoreCell,
            Op::ReadCell => Action::ReadCell,
            Op::DeleteCell => Action::DeleteCell,
            Op::Class(c) => {
                self.definition(c)?;
                Action::DefineClass(c)
            }
            Op::ImportAll => {
                let Some(Kind::Module(module)) = frame.fact(args[0]).kind() else {
                    return Err("wildcard import requires one source module".into());
                };
                Action::ImportAll(module)
            }
            Op::Import(n) | Op::ImportChild(n) if self.p.modules.contains_key(&n) => {
                Action::Import {
                    module: n,
                    conditional: matches!(op, Op::ImportChild(_)),
                }
            }
            Op::Import(n) if self.a.memory.contains_key(&Place::Registered(n)) => {
                Action::Load(Place::Registered(n))
            }
            Op::None | Op::Builtin(_) | Op::Import(_) | Op::Unbound(_) => Action::Token,
            Op::ReadLocal(n) | Op::ReadName(n) => Action::Local(n),
            Op::Fallback => Action::Fallback,
            Op::LoadGlobal(n) => {
                let slot = Place::Global(owner, n);
                if !args.is_empty() && !self.a.memory.contains_key(&slot) {
                    Action::Forward
                } else {
                    Action::Load(slot)
                }
            }
            Op::Get(n)
                if self.p.name(n) == "closed" && self.a.stream(frame.fact(args[0])).is_some() =>
            {
                Action::FileClosed
            }
            Op::Get(n)
                if frame.fact(args[0]).kind() == Some(Kind::Complex)
                    && matches!(self.p.name(n), "real" | "imag") =>
            {
                Action::ComplexPart {
                    imaginary: self.p.name(n) == "imag",
                }
            }
            Op::StoreGlobal(n) => Action::Store(Place::Global(owner, n)),
            Op::DeleteGlobal(n) => Action::Delete(Place::Global(owner, n)),
            Op::Set(n) | Op::Delete(n)
                if matches!(frame.fact(args[0]).kind(), Some(Kind::Handle(_))) =>
            {
                Action::EditField(n)
            }
            Op::Get(n)
                if let Some(kind) = frame.fact(args[0]).kind()
                    && let Some(field) = kind.native_projection(self.p, self.p.name(n)) =>
            {
                Action::HandleField(field)
            }
            Op::Get(n)
                if frame.fact(args[0]).kind() == Some(Kind::Exception)
                    && self.p.name(n) == "value" =>
            {
                Action::StopValue
            }
            Op::Get(n)
                if let Some(k) = frame.fact(args[0]).kind()
                    && let Some(m) = imre_analysis::PropertyMember::resolve(k, self.p.name(n)) =>
            {
                Action::PropertyMember(m)
            }
            Op::Get(n)
                if let Some(k) = frame.fact(args[0]).kind()
                    && let Some(view) =
                        imre_analysis::FunctionView::attribute(k, self.p.name(n)) =>
            {
                Action::FunctionAttribute(view)
            }
            Op::Get(n) | Op::Set(n) | Op::Delete(n)
                if let Some(k) = frame.fact(args[0]).kind()
                    && let Some(f) = imre_analysis::FunctionView::field(k, self.p.name(n)) =>
            {
                Action::FunctionField(f)
            }
            Op::Get(n) | Op::Set(n) | Op::Delete(n)
                if frame.fact(args[0]).kind() == Some(Kind::None) =>
            {
                Action::MissingAttribute(n)
            }
            Op::Get(n)
                if let Some(k) = frame.fact(args[0]).kind()
                    && imre_analysis::FunctionView::missing(k, self.p.name(n)) =>
            {
                Action::MissingAttribute(n)
            }
            Op::Get(n) | Op::From(n) if matches!(frame.fact(args[0]).kind(),Some(Kind::Module(m)) if self.p.modules.contains_key(&m)) => {
                Action::Load(self.field(site, n)?)
            }
            Op::Get(n)
                if matches!(
                    frame.fact(args[0]).without(Kind::None).kind(),
                    Some(Kind::Class(_) | Kind::Record(_))
                ) =>
            {
                match frame.fact(args[0]).without(Kind::None).kind() {
                    Some(Kind::Class(c)) => self.attribute(c, n, false)?,
                    Some(Kind::Record(c)) => self.attribute(c, n, true)?,
                    _ => unreachable!(),
                }
            }
            Op::Get(_) | Op::From(_) if let Some(projection) = self.a.projections.get(&site) => {
                match projection {
                    imre_analysis::Projection::Constant(c) => Action::Constant(*c),
                    imre_analysis::Projection::Element(i) => Action::Project(*i),
                }
            }
            Op::Get(n) | Op::From(n) => match fact.kind() {
                Some(Kind::Member(_) | Kind::Method(..)) => Action::Receiver,
                Some(Kind::Argv) if matches!(frame.fact(args[0]).kind(), Some(Kind::Module(_))) => {
                    Action::Argv
                }
                Some(
                    Kind::Ellipsis | Kind::NotImplemented | Kind::Native(_) | Kind::ModuleRegistry,
                ) if matches!(frame.fact(args[0]).kind(), Some(Kind::Module(_))) => Action::Token,
                _ => Action::Load(self.field(site, n)?),
            },
            Op::Set(n) => Action::Store(self.field(site, n)?),
            Op::Delete(n) => {
                self.remove_attribute(frame.fact(args[0]).without(Kind::None).kind(), n)?
            }
            Op::Call
                if let [target, value] = args
                    && frame.fact(*target).kind() == Some(Kind::Native(Builtin::Int))
                    && frame.fact(*value).kind() == Some(Kind::Float)
                    && frame.fact(*value).reals.truncated().is_some() =>
            {
                Action::Truncate
            }
            Op::Call | Op::CallNamed(_) | Op::Pull(_) => self.call_action(
                site,
                frame.fact(args[0]).kind().ok_or("unbounded dynamic call")?,
            )?,
            Op::Binary(_) | Op::Augment(_)
                if let (Some(left), Some(right)) =
                    (frame.fact(args[0]).kind(), frame.fact(args[1]).kind())
                    && let Some(plan) = imre_analysis::ListOp::resolve(op, left, right) =>
            {
                Action::Sequence(plan)
            }
            Op::Binary(bin) | Op::Augment(bin) => {
                let x = self.choose(frame.fact(args[0]))?;
                let y = self.choose(frame.fact(args[1]))?;
                match (bin, x, y) {
                    (Binary::Add, x, y) if x.span() && x == y => Action::JoinSpan,
                    (Binary::Mul, x, y)
                        if (x.span() && y.integer()) || (y.span() && x.integer()) =>
                    {
                        Action::RepeatSpan
                    }
                    _ => Action::Binary(
                        bin,
                        self.types.binary_path(bin, x, y, ty)?.refined(
                            bin,
                            frame.fact(args[0]),
                            frame.fact(args[1]),
                        ),
                    ),
                }
            }
            Op::Unary(u) => Action::Unary(u),
            Op::Compare(_)
                if args.iter().all(|&v| {
                    frame.fact(v).kind().is_some_and(|k| {
                        k.singleton() || matches!(k, Kind::Tuple(_) | Kind::Str | Kind::Bytes)
                    })
                }) && fact.truth().is_some() =>
            {
                Action::Flag(fact.truth().unwrap())
            }
            Op::Compare(c) => Action::Compare(c),
            Op::Magnitude(c) => Action::Magnitude(c),
            Op::Truth => Action::Truth,
            test @ (Op::IsUnbound | Op::IsFunction(_) | Op::IsRecord(_) | Op::IsBuiltin(_)) => {
                Action::Matches(test.tested().unwrap())
            }
            Op::FitsIndex(max) => Action::FitsIndex(max),
            Op::Tuple => Action::Tuple,
            Op::List => Action::List,
            Op::ListBuilder => {
                let x = self.choose(frame.fact(args[0]))?;
                Action::ListBuilder(Hint::for_source(self.types.get(x)))
            }
            Op::SetLiteral => Action::Set,
            Op::Dict => Action::Dict,
            Op::Index | Op::SetIndex | Op::DeleteIndex
                if frame.fact(args[0]).kind() == Some(Kind::ModuleRegistry) =>
            {
                let key = frame.fact(args[1]).text().ok_or("unresolved module key")?;
                let slot = Place::Registered(key);
                match op {
                    Op::Index if self.p.modules.contains_key(&key) => Action::Loaded(key),
                    Op::Index if self.p.name(key) == "sys" => Action::Token,
                    Op::Index => Action::Load(slot),
                    Op::SetIndex => Action::Store(slot),
                    _ => Action::Delete(slot),
                }
            }
            Op::Index | Op::SetIndex | Op::DeleteIndex
                if frame.fact(args[1]).kind() == Some(Kind::Slice) =>
            {
                Action::Section(Box::new(
                    self.a
                        .sections
                        .get(&site)
                        .ok_or("missing slice plan")?
                        .clone(),
                ))
            }
            Op::Index => match (frame.fact(args[0]).kind(), frame.fact(args[1]).exact_int()) {
                (Some(Kind::Tuple(len)), Some(index)) => {
                    let normalized = if index < 0 {
                        index + i64::from(len)
                    } else {
                        index
                    };
                    if (0..i64::from(len)).contains(&normalized) {
                        Action::Project(normalized as u32)
                    } else {
                        Action::TupleBoundsError
                    }
                }
                _ => Action::Index(Bounds::select(self.a, body, frame, args)),
            },
            Op::SetIndex => Action::SetIndex(Bounds::select(self.a, body, frame, args)),
            Op::Unpack(n) => Action::Unpack {
                arity: n,
                exact: self
                    .a
                    .stable_length(frame.fact(args[0]))
                    .and_then(|n| n.single())
                    == Some(i64::from(n)),
            },
            Op::Project(i) => Action::Project(i),
            Op::Iter if frame.fact(args[0]).kind() == Some(Kind::Iterator) => Action::ReuseIterator,
            Op::Iter | Op::Map(_) => Action::Iterator,
            Op::Advance => Action::Advance,
            Op::Delegate(channel) => Action::Delegate(channel),
            Op::CloseDelegate => Action::CloseDelegate,
            Op::Completion => Action::Completion,
            Op::Ready => Action::Ready,
            Op::Item => Action::Item,
            Op::Handles => Action::Handles,
            Op::Exception => Action::Exception,
            Op::Traceback => Action::Traceback,
            Op::EndHandler => Action::EndHandler,
            Op::CheckDispatch(_) => Action::CheckDispatch,
            Op::CheckPattern(_) => Action::CheckPattern,
            Op::Render(id) => Action::Render(id),
            Op::OperandError(op) => Action::OperandError(op),
            Op::ActiveError => Action::ActiveError,
            Op::Sent => Action::Sent,
            _ => return Err(format!("no physical operation for {op:?}")),
        };
        if matches!(self.types.get(ty),Layout::Variant(tags) if tags.iter().filter(|(_,ty)|*ty==Ty::ERASED).count()>1)
        {
            return Err("erased call targets need runtime identity".into());
        }
        let evidence = match action {
            Action::Index(Bounds::Checked)
            | Action::SetIndex(Bounds::Checked)
            | Action::Unpack { exact: false, .. } => Evidence::Checked,
            Action::Index(_) | Action::SetIndex(_) | Action::Unpack { .. } => Evidence::Proven,
            _ => evidence,
        };
        Ok(Inst {
            ty,
            action,
            evidence,
            allocation: crate::Allocation::None,
        })
    }
}

/// Normalize a scalar list index exactly once. All unchecked choices
/// require either a stable interval or a relation to this exact list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bounds {
    Checked,
    Forward,
    FromEnd,
    Either,
}
impl Bounds {
    pub(crate) fn select(
        a: &Analysis,
        body: &imre_ir::Body,
        frame: &imre_analysis::Frame,
        args: &[Value],
    ) -> Self {
        let (object, index) = (frame.fact(args[0]), frame.fact(args[1]));
        if object.kind() != Some(Kind::List) || !index.kind().is_some_and(Kind::integer) {
            return Self::Checked;
        }
        let (Some(n), Some(lo), Some(hi)) = (
            a.stable_length(object).and_then(|x| x.min),
            index.interval.min,
            index.interval.max,
        ) else {
            return Self::Checked;
        };
        if n <= 0 || lo < -n || hi >= n {
            return if a.forward_index(body, frame, args[0], args[1]) {
                Self::Forward
            } else {
                Self::Checked
            };
        }
        if lo >= 0 {
            Self::Forward
        } else if hi < 0 {
            Self::FromEnd
        } else {
            Self::Either
        }
    }
}
