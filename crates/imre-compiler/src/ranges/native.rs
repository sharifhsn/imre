//! Module-local integer facts for the final native emitter.
//!
//! A proof is a union over *all* syntactic writers, independent of control
//! flow and receiver identity. An unknown input invalidates its destination.
//! Resolve dependencies only after all their inputs are proven, leaving
//! cycles without evidence unknown. This pass never assumes that a value read
//! at one site still occupies a field at a later site.

use super::{
    Builtin, Expr, ExprKind, HashMap, HashSet, Interval, Module, RangeFacts, Statement, Type,
};
use crate::ir::{self, Node};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Parameter(usize, usize),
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
    needed: usize,
    uses: Vec<Place>,
}

#[derive(Default)]
struct Proof {
    sources: HashMap<Place, Sources>,
    escaped: HashSet<usize>,
    excluded: HashSet<usize>,
}

impl Proof {
    fn store(&mut self, into: Place, value: Interval) {
        let slot = self.sources.entry(into).or_default();
        slot.known = Some(slot.known.unwrap_or(Interval::exact(0)).join(value));
    }

    fn input(
        &mut self,
        into: Place,
        value: &Expr,
        params: &HashMap<usize, Place>,
        local: &RangeFacts<'_>,
    ) {
        // Only use a nullable field's payload on the successful unwrap
        // edge. The absent representation is not a tagged integer.
        let value = match &value.kind {
            ExprKind::Present(inner) if inner.ty == Type::Int => inner.as_ref(),
            _ => value,
        };
        if value.ty == Type::Int
            && let Some(range) = local.integer(value)
        {
            self.store(into, Interval::bounded(range.min.into(), range.max.into()));
            return;
        }
        let from = match &value.kind {
            ExprKind::Local(slot) if value.ty == Type::Int => params.get(slot).copied(),
            ExprKind::Unwrap(inner) if value.ty == Type::Int => field(inner),
            ExprKind::Field(..) if value.ty == Type::Int => field(value),
            _ => None,
        };
        if let Some(from) = from {
            self.sources.entry(from).or_default().uses.push(into);
            self.sources.entry(into).or_default().needed += 1;
        } else {
            self.store(into, Interval::UNKNOWN);
        }
    }

    fn solve(mut self) -> Bounds {
        let mut ready = self
            .sources
            .iter()
            .filter_map(|(&place, source)| (source.needed == 0).then_some(place))
            .collect::<Vec<_>>();
        let mut proven = Bounds::default();
        while let Some(place) = ready.pop() {
            let source = self.sources.remove(&place).unwrap();
            let Some(range) = source.known.filter(|range| range.small().is_some()) else {
                continue;
            };
            match place {
                Place::Field(class, _) if self.excluded.contains(&class) => continue,
                Place::Parameter(id, _) if self.escaped.contains(&id) => continue,
                _ => {}
            }
            proven.0.insert(place, range);
            for next in source.uses {
                self.store(next, range);
                let slot = self.sources.get_mut(&next).unwrap();
                slot.needed -= 1;
                if slot.needed == 0 {
                    ready.push(next);
                }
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
        let mut params = function
            .params
            .iter()
            .filter_map(|&slot| {
                (function.locals[slot] == Type::Int).then_some((slot, Place::Parameter(id, slot)))
            })
            .collect::<HashMap<_, _>>();
        if !params.is_empty() {
            ir::walk_writes(&function.body, |slot, _| {
                params.remove(&slot);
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
                            proof.input(place, value, &params, local);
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
                                    &params,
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
