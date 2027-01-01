//! Module-local integer facts for the final native emitter.
//!
//! A proof is a union over *all* syntactic writers, independent of control
//! flow and receiver identity. An unknown input invalidates its destination.
//! Follow copy edges in both acyclic and recursive code. A cycle can carry
//! finite evidence but cannot create it. This pass never assumes that a value read
//! at one site still occupies a field at a later site.

use super::{
    Builtin, Expr, ExprKind, HashMap, HashSet, Interval, Module, RangeFacts, Statement, Type,
};
use crate::ir::{self, Node};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Parameter(usize, usize),
    Local(usize, usize),
    Field(usize, usize),
}

#[derive(Default)]
pub(super) struct Bounds(HashMap<Place, Interval>);

impl Bounds {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn param(&self, function: usize, slot: usize) -> Interval {
        self.get(Place::Parameter(function, slot))
    }

    fn get(&self, place: Place) -> Interval {
        self.0.get(&place).copied().unwrap_or(Interval::UNKNOWN)
    }

    pub(super) fn field_value(&self, owner: Type, index: usize) -> Interval {
        if let Type::Class(class) = owner {
            return self.get(Place::Field(class, index));
        }
        Interval::UNKNOWN
    }
}

fn field(expr: &Expr) -> Option<Place> {
    let ExprKind::Field(owner, index) = &expr.kind else {
        return None;
    };
    let Type::Class(class) = owner.ty else {
        return None;
    };
    Some(Place::Field(class, *index))
}

#[derive(Default)]
struct Sources {
    // Include zero for initialization and teardown. A missing writer
    // cannot, on its own, establish an interval.
    known: Option<Interval>,
    uses: Vec<usize>,
}

#[derive(Default)]
struct Proof {
    slots: HashMap<Place, usize>,
    sources: Vec<Sources>,
    escaped: HashSet<usize>,
    excluded: HashSet<usize>,
}

impl Proof {
    fn slot(&mut self, place: Place) -> usize {
        *self.slots.entry(place).or_insert_with(|| {
            self.sources.push(Sources::default());
            self.sources.len() - 1
        })
    }

    fn copy(&mut self, into: Place, from: Place) {
        let target = self.slot(into);
        let source = self.slot(from);
        self.sources[source].uses.push(target);
    }

    fn store(&mut self, into: Place, value: Interval) {
        let index = self.slot(into);
        let slot = &mut self.sources[index];
        slot.known = Some(slot.known.unwrap_or(Interval::exact(0)).join(value));
    }

    fn input(
        &mut self,
        into: Place,
        value: &Expr,
        locals: &HashMap<usize, Place>,
        local: &RangeFacts<'_>,
    ) {
        // Only use a nullable field's payload on the successful unwrap
        // edge. The absent representation is not a tagged integer.
        let value = match &value.kind {
            ExprKind::Present(inner) if inner.ty == Type::Int => inner.as_ref(),
            ExprKind::Absent(_) => return,
            ExprKind::Scope { value, .. } => return self.input(into, value, locals, local),
            ExprKind::Conditional(_, left, right) => {
                self.input(into, left, locals, local);
                self.input(into, right, locals, local);
                return;
            }
            _ => value,
        };
        if value.ty == Type::Int
            && let Some(range) = local.integer(value)
        {
            self.store(into, Interval::bounded(range.min.into(), range.max.into()));
            return;
        }
        let from = match &value.kind {
            ExprKind::Local(slot) if value.ty == Type::Int => locals.get(slot).copied(),
            ExprKind::Unwrap(inner) if value.ty == Type::Int => field(inner),
            ExprKind::Field(..) if value.ty == Type::Int => field(value),
            _ => None,
        };
        if let Some(from) = from {
            self.copy(into, from);
        } else {
            self.store(into, Interval::UNKNOWN);
        }
    }

    // Only plain copies are edges. Hence each seed's interval can only
    // be joined into its users, never transformed (e.g. by adding one).
    // Visit the strongest seed first for each extremum. Its entire
    // reachable region is now final, including strongly connected
    // components. Iterative traversal touches every edge at most once
    // per pass regardless of recursion depth or writer order.
    fn extrema(&self, lower: bool) -> Vec<Option<i64>> {
        let mut seeds: Vec<_> = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(id, source)| {
                let range = source.known?.small()?;
                Some((if lower { range.min } else { range.max }, id))
            })
            .collect();
        seeds.sort_unstable();
        if !lower {
            seeds.reverse();
        }
        let mut values = vec![None; self.sources.len()];
        let mut pending = Vec::new();
        for (value, seed) in seeds {
            pending.push(seed);
            while let Some(id) = pending.pop() {
                if values[id].is_none() {
                    values[id] = Some(value);
                    pending.extend_from_slice(&self.sources[id].uses);
                }
            }
        }
        values
    }

    fn solve(self) -> Bounds {
        let lo = self.extrema(true);
        let hi = self.extrema(false);
        // A finite seed at the destination cannot compensate for an
        // unknown writer upstream, including an entirely unseeded cycle.
        let mut unknown = vec![false; self.sources.len()];
        let mut pending = Vec::new();
        for (&place, &i) in &self.slots {
            let external = match place {
                Place::Field(class, _) => self.excluded.contains(&class),
                Place::Parameter(id, _) => self.escaped.contains(&id),
                Place::Local(..) => false,
            };
            if external
                || lo[i].is_none()
                || self.sources[i]
                    .known
                    .is_some_and(|range| range.small().is_none())
            {
                pending.push(i);
            }
        }
        while let Some(i) = pending.pop() {
            if !unknown[i] {
                unknown[i] = true;
                pending.extend_from_slice(&self.sources[i].uses);
            }
        }
        let mut proven = Bounds::default();
        for (place, i) in self.slots {
            if !unknown[i]
                && !matches!(place, Place::Local(..))
                && let (Some(min), Some(max)) = (lo[i], hi[i])
            {
                proven
                    .0
                    .insert(place, Interval::bounded(min.into(), max.into()));
            }
        }
        proven
    }
}

pub(super) fn infer(module: &Module, local: &RangeFacts<'_>) -> Bounds {
    let mut proof = Proof::default();
    proof
        .excluded
        .extend(module.json_records.iter().map(|schema| schema.class));
    for (index, meta) in module.class_metadata.iter().enumerate() {
        if meta.attribute_type.is_some() || meta.value_struct {
            proof.excluded.insert(index);
        }
        proof.escaped.extend(meta.repr_method);
        proof.escaped.extend(meta.str_method);
    }
    for index in 0..module.class_fields.len() {
        // An inherited method can write through the base layout even when
        // the object was allocated by a concrete constructor.
        let children = module.types.concrete_subclasses(index);
        if !children.is_empty() {
            proof.excluded.insert(index);
            for &child in children.iter() {
                if let Type::Class(id) = child {
                    proof.excluded.insert(id);
                }
            }
        }
    }
    for (id, function) in module.functions.iter().chain([&module.entry]).enumerate() {
        // Include ordinary local temporaries in the copy graph. Bind,
        // moves, mutation, and implicit loop writes lack a plain RHS
        // and invalidate every dependent proof. A reassigned formal
        // also has its incoming argument as a possible source.
        let mut locals = HashMap::new();
        for &slot in &function.params {
            if function.locals[slot] == Type::Int {
                locals.insert(slot, Place::Parameter(id, slot));
            }
        }
        if function.locals.contains(&Type::Int) {
            ir::walk_writes(&function.body, |slot, _| {
                if function.locals[slot] == Type::Int {
                    let place = Place::Local(id, slot);
                    if let Some(source @ Place::Parameter(..)) = locals.insert(slot, place) {
                        proof.copy(place, source);
                    }
                }
            });
            ir::walk_writes(&function.body, |slot, rhs| {
                if let Some(&place) = locals.get(&slot) {
                    if let Some(value) = rhs {
                        proof.input(place, value, &locals, local);
                    } else {
                        proof.store(place, Interval::UNKNOWN);
                    }
                }
            });
        }
        let safe = ir::all_nodes(&function.body, &mut |node, _| {
            match node {
                Node::Statement(
                    statement @ (Statement::SetField(receiver, index, value)
                    | Statement::AugmentField(receiver, index, _, value)),
                ) => {
                    let Type::Class(class) = receiver.ty else {
                        return true;
                    };
                    let Some(&ty) = module
                        .class_fields
                        .get(class)
                        .and_then(|fields| fields.get(*index))
                    else {
                        return false;
                    };
                    if ty == Type::Int || module.types.payload(ty) == Some(Type::Int) {
                        let place = Place::Field(class, *index);
                        if matches!(statement, Statement::AugmentField(..)) {
                            proof.store(place, Interval::UNKNOWN);
                        } else {
                            proof.input(place, value, &locals, local);
                        }
                    }
                }
                Node::Statement(_) => {}
                Node::Expression(value) => match &value.kind {
                    ExprKind::Call(callee, args)
                    | ExprKind::Construct {
                        initializer: callee,
                        args,
                    } => {
                        let constructor = matches!(value.kind, ExprKind::Construct { .. });
                        let Some(target) = module.functions.get(*callee) else {
                            return false;
                        };
                        let skip = usize::from(constructor);
                        if target.params.len() != args.order.len() + skip {
                            proof.escaped.insert(*callee);
                            return true;
                        }
                        if constructor && target.locals[target.params[0]] != value.ty {
                            return false;
                        }
                        for (&slot, &source) in target.params[skip..].iter().zip(&args.order) {
                            if target.locals[slot] == Type::Int {
                                proof.input(
                                    Place::Parameter(*callee, slot),
                                    &args.values[source],
                                    &locals,
                                    local,
                                );
                            }
                        }
                    }
                    ExprKind::Callable { function, .. }
                    | ExprKind::Builtin(
                        Builtin::StaticFunction(function)
                        | Builtin::DefaultCallable(function)
                        | Builtin::BoxedResultCallable(function),
                        _,
                    ) => {
                        proof.escaped.insert(*function);
                        proof
                            .escaped
                            .extend(module.types.original_cache_body(*function));
                    }
                    // A view may alias another nominal layout. Reject the whole proof
                    // rather than assuming two names imply disjoint field storage.
                    ExprKind::Builtin(Builtin::RecordView, _) => return false,
                    ExprKind::Builtin(op, _) => {
                        if let Type::Class(class) =
                            module.types.payload(value.ty).unwrap_or(value.ty)
                            && !matches!(
                                op,
                                Builtin::ListGet(_)
                                    | Builtin::SequenceGetInBounds
                                    | Builtin::RecordCopy
                                    | Builtin::GlobalGet(_)
                                    | Builtin::MutableGlobalGet(_)
                            )
                        {
                            proof.excluded.insert(class);
                        }
                    }
                    _ => {}
                },
            }
            true
        });
        if !safe {
            return Bounds::default();
        }
    }
    proof.solve()
}
