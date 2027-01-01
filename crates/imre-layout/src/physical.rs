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
    Checked,
    Float,
    Alternatives,
}

/// Storage precision and descriptor binding are independent. A Python
/// function in a class binds self, the same value in a field does not.
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub slot: Place,
    pub bind: bool,
}

#[derive(Clone, Debug)]
pub enum Action {
    Parameter,
    Token,
    Flag(bool),
    Integer(Symbol),
    Float(Symbol),
    Text(Symbol),
    Argv,
    Local(Symbol),
    Loaded(Symbol),
    DefineClass(Class),
    Lookup {
        name: Symbol,
        candidates: Box<[Candidate]>,
    },
    Import {
        module: Symbol,
        conditional: bool,
    },
    Load(Place),
    Store(Place),
    Delete(Place),
    Receiver,
    Function(Func),
    New(Class, Option<Call>),
    Direct(Call),
    Native(Builtin),
    Member(Member),
    Unary(Unary),
    Binary(Binary, NumberPath),
    Compare(Compare),
    Truth,
    Tuple,
    List,
    Set,
    Dict,
    Index,
    TupleBoundsError,
    SetIndex,
    Unpack(u32),
    Project(u32),
    Iterator,
    Advance,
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

/// Semantic IDs also index the physical arrays. New physical control flow
/// may be introduced when expanding a checked action or a conversion.
#[derive(Debug)]
pub struct Plan<'a> {
    pub program: &'a Program,
    pub analysis: &'a Analysis,
    pub types: Types,
    pub bodies: Vec<Option<BodyPlan>>,
    pub slots: BTreeMap<Place, Ty>,
}

impl Plan<'_> {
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
                | Place::Default(..)
                | Place::Registered(_)
        ) {
            slots.insert(slot, select.choose(fact).map_err(global)?);
        }
    }
    let mut bodies = Vec::with_capacity(p.functions.len());
    for (index, frame) in a.frames.iter().enumerate() {
        if !frame.reachable() {
            bodies.push(None);
            continue;
        }
        let function = Func::at(index);
        let body = &p.function(function).body;
        let result = if frame.result.bottom() {
            Ty::NONE
        } else {
            select.choose(&frame.result).map_err(global)?
        };
        let mut budget = crate::placement::Budget::default();
        let mut values = vec![None; body.values().len()];
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.params(b).iter().chain(body.ops(b)) {
                let site = Site { function, value: v };
                let mut inst = select.instruction(site).map_err(|s| p.at(function, v, s))?;
                inst.allocation = budget.select(&inst.action, site, a, &select.types, &slots);
                values[v.index()] = Some(inst);
            }
        }
        bodies.push(Some(BodyPlan { values, result }));
    }
    let plan = Plan {
        program: p,
        analysis: a,
        types: select.types,
        bodies,
        slots,
    };
    verify::check(&plan)?;
    Ok(plan)
}

impl Selector<'_> {
    fn attribute(&self, c: Class, name: Symbol, instance: bool) -> Result<Action, String> {
        let mut candidates = Vec::new();
        let field = Place::Field(c, name);
        if instance {
            self.direct_member(c, name, Op::Get(name))?;
        }
        if instance && self.a.memory.contains_key(&field) {
            if self.a.initialized.contains(&field) {
                return Ok(Action::Load(field));
            }
            candidates.push(Candidate {
                slot: field,
                bind: false,
            });
        }
        for slot in self.a.class_path(self.p, c, name) {
            let Some(binding) = self.a.memory.get(&slot) else {
                continue;
            };
            if !instance && self.a.has_hook(self.p, slot, "__get__") {
                return Err("class member requires descriptor dispatch".into());
            }
            let bind = instance && matches!(binding.kind(), Some(Kind::Function(_)));
            if instance
                && !bind
                && binding
                    .kinds
                    .as_slice()
                    .is_none_or(|kinds| kinds.iter().any(|k| matches!(k, Kind::Function(_))))
            {
                return Err("polymorphic descriptor needs guarded binding".into());
            }
            candidates.push(Candidate { slot, bind });
        }
        match candidates.as_slice() {
            [] => Err(format!("missing member {}", self.p.name(name))),
            [
                Candidate {
                    slot: slot @ Place::Field(..),
                    ..
                },
            ] => Ok(Action::Load(*slot)),
            _ => Ok(Action::Lookup {
                name,
                candidates: candidates.into_boxed_slice(),
            }),
        }
    }

    fn field(&self, site: Site, n: Symbol) -> Result<Place, String> {
        let body = &self.p.function(site.function).body;
        let receiver = self.a.frame(site.function).fact(body.args(site.value)[0]);
        match receiver.without(Kind::None).kind() {
            Some(Kind::Record(class)) => {
                self.direct_member(class, n, body.op(site.value))?;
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

    fn instruction(&mut self, site: Site) -> Result<Inst, String> {
        let frame = self.a.frame(site.function);
        let owner = self.p.function(site.function).file;
        let body = &self.p.function(site.function).body;
        let op = body.op(site.value);
        let args = body.args(site.value);
        let fact = frame.fact(site.value);
        let ty = self.choose(fact)?;
        let evidence = if self.a.policy.wrap() && ty == Ty::WORD {
            Evidence::AssumedWord
        } else if ty == Ty::INTEGER {
            Evidence::General
        } else if matches!(op, Op::ReadLocal(_) | Op::Get(_) | Op::Index) {
            Evidence::Checked
        } else {
            Evidence::Proven
        };
        let action = match op {
            Op::Param => Action::Parameter,
            Op::Int(n) => Action::Integer(n),
            Op::Float(n) => Action::Float(n),
            Op::Str(n) => Action::Text(n),
            Op::Bool(b) => Action::Flag(b),
            Op::Function(f) => Action::Function(f),
            Op::Class(c) => {
                self.definition(c)?;
                Action::DefineClass(c)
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
            Op::ReadLocal(n) => Action::Local(n),
            Op::LoadGlobal(n) => Action::Load(Place::Global(owner, n)),
            Op::StoreGlobal(n) => Action::Store(Place::Global(owner, n)),
            Op::DeleteGlobal(n) => Action::Delete(Place::Global(owner, n)),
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
            Op::Get(n) | Op::From(n) => match fact.kind() {
                Some(Kind::Member(_) | Kind::Method(..)) => Action::Receiver,
                Some(Kind::Argv) if matches!(frame.fact(args[0]).kind(), Some(Kind::Module(_))) => {
                    Action::Argv
                }
                Some(Kind::Native(_) | Kind::ModuleRegistry)
                    if matches!(frame.fact(args[0]).kind(), Some(Kind::Module(_))) =>
                {
                    Action::Token
                }
                _ => Action::Load(self.field(site, n)?),
            },
            Op::Set(n) => Action::Store(self.field(site, n)?),
            Op::Delete(n) => Action::Delete(self.field(site, n)?),
            Op::Call | Op::CallNamed(_) => {
                let binding = match frame.calls.get(&site.value).map(Vec::as_slice) {
                    Some([call]) => Some(call.clone()),
                    None => None,
                    _ => return Err("multiple callees need a dispatch plan".into()),
                };
                match frame.fact(args[0]).kind() {
                    Some(Kind::Function(_) | Kind::Method(..)) => {
                        Action::Direct(binding.ok_or("missing call binding")?)
                    }
                    Some(Kind::Class(c)) => {
                        self.construct(c)?;
                        Action::New(c, binding)
                    }
                    Some(Kind::Native(Builtin::Iter)) if args.len() == 2 && op == Op::Call => {
                        Action::Iterator
                    }
                    Some(Kind::Native(b)) => Action::Native(b),
                    Some(Kind::Member(m)) => Action::Member(m),
                    _ => return Err("unbounded dynamic call".into()),
                }
            }

            Op::Binary(bin) | Op::Augment(bin) => {
                let x = self.choose(frame.fact(args[0]))?;
                let y = self.choose(frame.fact(args[1]))?;
                let path = if x.small() && y.small() && ty.small() {
                    NumberPath::Word
                } else if x.integer() && y.integer() && ty.integer() {
                    NumberPath::Checked
                } else if x.numeric() && y.numeric() && ty == Ty::FLOAT {
                    NumberPath::Float
                } else {
                    NumberPath::Alternatives
                };
                Action::Binary(bin, path)
            }
            Op::Unary(u) => Action::Unary(u),
            Op::Compare(_)
                if args
                    .iter()
                    .all(|&v| frame.fact(v).kind().is_some_and(Kind::singleton))
                    && fact.truth().is_some() =>
            {
                Action::Flag(fact.truth().unwrap())
            }
            Op::Compare(c) => Action::Compare(c),
            Op::Truth => Action::Truth,
            Op::Tuple => Action::Tuple,
            Op::List => Action::List,
            Op::SetLiteral => Action::Set,
            Op::Dict => Action::Dict,
            Op::Index | Op::SetIndex | Op::DeleteIndex
                if frame.fact(args[0]).kind() == Some(Kind::ModuleRegistry) =>
            {
                let key = frame.fact(args[1]).text.ok_or("unresolved module key")?;
                let slot = Place::Registered(key);
                match op {
                    Op::Index if self.p.modules.contains_key(&key) => Action::Loaded(key),
                    Op::Index if self.p.name(key) == "sys" => Action::Token,
                    Op::Index => Action::Load(slot),
                    Op::SetIndex => Action::Store(slot),
                    _ => Action::Delete(slot),
                }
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
                _ => Action::Index,
            },
            Op::SetIndex => Action::SetIndex,
            Op::Unpack(n) => Action::Unpack(n),
            Op::Project(i) => Action::Project(i),
            Op::Iter => Action::Iterator,
            Op::Advance => Action::Advance,
            Op::Ready => Action::Ready,
            Op::Item => Action::Item,
            _ => return Err(format!("no physical operation for {op:?}")),
        };
        if matches!(self.types.get(ty),Layout::Variant(tags) if tags.iter().filter(|(_,ty)|*ty==Ty::ERASED).count()>1)
        {
            return Err("erased call targets need runtime identity".into());
        }
        Ok(Inst {
            ty,
            action,
            evidence,
            allocation: crate::Allocation::None,
        })
    }
}
