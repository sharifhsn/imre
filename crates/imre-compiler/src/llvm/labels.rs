//! Reuse successful, deterministic transforms of short string labels. Work
//! that depends on receiver state, mutates an input, or calls arbitrary Python
//! must still run each time.
use super::*;
use crate::ir::{self, Node};
use std::collections::HashSet;

/// Frozen strings cannot change. A mutable alias table must be a literal
/// observed only by non-escaping dictionary reads. Both need exactly one store.
fn fixed_tables(m: &Module) -> HashSet<usize> {
    #[derive(Default, Clone)]
    struct Uses {
        writes: usize,
        literal: bool,
        reads: usize,
        lookups: usize,
    }
    let mut slots = vec![Uses::default(); m.globals.len()];
    for f in m.functions.iter().chain([&m.entry]) {
        ir::walk_expressions(&f.body, &mut |e| {
            let ExprKind::Builtin(op, args) = &e.kind else {
                return;
            };
            match op {
                Builtin::GlobalSet(i) => {
                    slots[*i].writes += 1;
                    slots[*i].literal = matches!(&args[0].kind, ExprKind::Dict(items)
                        if items.iter().all(|item|
                            item.key.as_ref().is_some_and(|k| matches!(k.kind, ExprKind::Str(_)))
                            && matches!(&item.value.kind, ExprKind::Str(s) if s.len() <= 64)))
                        || matches!(&args[0].kind, ExprKind::Builtin(Builtin::FreezeStrings, inputs)
                            if matches!(&inputs[0].kind, ExprKind::List(items)
                                if items.iter().all(|s| matches!(s.kind, ExprKind::Str(_)))));
                }
                Builtin::GlobalGet(i) => slots[*i].reads += 1,
                Builtin::DictGetDefault => {
                    let mut source = &args[0];
                    while let ExprKind::Scope { value, .. } = &source.kind {
                        source = value;
                    }
                    if let ExprKind::Builtin(Builtin::GlobalGet(i), _) = source.kind {
                        slots[i].lookups += 1;
                    }
                }
                _ => {}
            }
        });
    }
    slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            (s.writes == 1
                && s.literal
                && (m.globals[i] == Type::FrozenStrings || s.reads == s.lookups))
                .then_some(i)
        })
        .collect()
}

/// Bound retained record trees. Equality and repr must not expose identity.
fn immutable(m: &Module, ty: Type, remaining: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let ty = m.types.payload(ty).unwrap_or(ty);
    match ty {
        Type::None | Type::Str => true,
        Type::Tuple(_) => m
            .types
            .fields(ty)
            .unwrap()
            .iter()
            .all(|&t| immutable(m, t, remaining)),
        Type::Class(i) => {
            let cls = &m.class_metadata[i];
            cls.frozen_initializer.is_some()
                && cls.field_equality
                && cls.dataclass_repr
                && m.class_fields[i]
                    .iter()
                    .all(|&t| immutable(m, t, remaining))
        }
        _ => false,
    }
}

struct Proof<'a> {
    m: &'a Module,
    tables: &'a HashSet<usize>,
    budget: usize,
    splits: usize,
}

/// A split may return both classifications and lists of its short fields.
/// Such records can only be reused at a caller that keeps all lists private.
fn list_record(m: &Module, ty: Type) -> bool {
    matches!(ty, Type::Tuple(_))
        && m.types.fields(ty).is_some_and(|fields| {
            fields.len() <= 16
                && fields
                    .iter()
                    .any(|&t| m.types.element(t) == Some(Type::Str))
                && fields
                    .iter()
                    .all(|&t| t == Type::Str || m.types.element(t) == Some(Type::Str))
        })
}

impl Proof<'_> {
    fn pure(&mut self, id: usize, outer: bool) -> bool {
        let f = &self.m.functions[id];
        if self.m.recursive_functions.contains(&id)
            || self.m.source_frames.get(id).is_some_and(Option::is_some)
            || !(immutable(self.m, f.returns, &mut 16) || outer && list_record(self.m, f.returns))
        {
            return false;
        }
        // Only the string contributes to the result. Methods may pass an
        // opaque receiver on to other checked methods but cannot read fields.
        let Some((&s, receiver)) = f.params.split_last() else {
            return false;
        };
        if f.locals[s] != Type::Str
            || !(receiver.is_empty()
                || matches!(receiver, [r]
            if matches!(f.locals[*r], Type::Class(c) if self.m.class_metadata[c].frozen_initializer.is_none())))
        {
            return false;
        }
        for statement in &f.body {
            let suite = if let Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } = statement
            {
                // An error path may log, but it must unconditionally leave
                // this parser without a result. Null is never cached.
                if !outer
                    || !orelse.is_empty()
                    || !finalbody.is_empty()
                    || !handlers.iter().all(|h| {
                        matches!(h.body.as_slice(), [prefix @ .., Statement::Return(v)]
                        if ir::omitted(v) && prefix.iter().all(|s| matches!(s,Statement::Expr(_))))
                    })
                {
                    return false;
                }
                body
            } else {
                std::slice::from_ref(statement)
            };
            if !ir::all_nodes(suite, &mut |node, _| self.node(node)) {
                return false;
            }
        }
        true
    }

    fn node(&mut self, node: Node<'_>) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        let e = match node {
            Node::Statement(s) => {
                return matches!(
                    s,
                    Statement::Assign(..)
                        | Statement::Expr(_)
                        | Statement::Return(_)
                        | Statement::If(..)
                );
            }
            Node::Expression(e) => e,
        };
        match &e.kind {
            ExprKind::Str(s) => s.len() <= 64,
            ExprKind::List(items) => items.is_empty(),
            ExprKind::Unary(UnaryOp::USub, value) => matches!(value.kind, ExprKind::Int(_)),
            ExprKind::Local(_)
            | ExprKind::Scope { .. }
            | ExprKind::Conditional(..)
            | ExprKind::Tuple(_)
            | ExprKind::None
            | ExprKind::Int(_)
            | ExprKind::Present(_)
            | ExprKind::Absent(_) => true,
            ExprKind::Compare(values, _) => {
                values.iter().all(|v| matches!(v.ty, Type::Int | Type::Str))
            }
            ExprKind::Call(id, _) => {
                self.budget = self.budget.saturating_sub(16);
                self.pure(*id, false)
            }
            ExprKind::Construct { initializer, args } => matches!(e.ty, Type::Class(i)
                if self.m.class_metadata[i].frozen_initializer == Some(*initializer) && records::field_initializer(self.m,i,*initializer,args)),
            ExprKind::Builtin(op, args) => match op {
                Builtin::GlobalGet(i) => self.tables.contains(i),
                Builtin::SetContains => args[1].ty == Type::FrozenStrings,
                Builtin::Len | Builtin::ListGet(_) | Builtin::Slice => {
                    matches!(args[0].ty, Type::List(_) | Type::Str)
                }
                Builtin::DictGetDefault | Builtin::SplitTextLen | Builtin::SplitTextField(..) => {
                    true
                }
                Builtin::StringJoin => matches!(&args[0].kind, ExprKind::Str(s) if s.len() <= 1),
                _ if e.byte_split().is_some()
                    || matches!(op, Builtin::SplitTextSource { byte: Some(_), .. }) =>
                {
                    self.splits += 1;
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }
}

/// Count backwards from operations that only observe list elements. Each use
/// of the parser's result must project a scalar or bind a private list. A
/// move, retag, write through an alias, or call with the list disqualifies it.
fn private_calls(f: &Function, ids: &HashSet<usize>, calls: &mut HashSet<*const CallArgs>) {
    let (mut reads, _) = f.local_uses();
    let mut assignments = Vec::new();
    ir::walk_nodes(&f.body, &mut |node, parent| match node {
        Node::Statement(Statement::Assign(to, expr)) if f.locals[*to] == expr.ty => {
            assignments.push((*to, expr));
        }
        Node::Expression(expr) if matches!(expr.ty, Type::List(_)) => {
            if let ExprKind::Local(i) = expr.kind
                && f.locals[i] == expr.ty
                && let Some(parent) = parent
                && matches!(
                    parent.kind,
                    ExprKind::Binary(Binary::Add, _, _, ..)
                        | ExprKind::Builtin(
                            Builtin::Len | Builtin::ListGet(_) | Builtin::StringListContains,
                            _
                        )
                )
            {
                reads[i] -= 1;
            }
        }
        _ => {}
    });
    // Tuple unpacking snapshots fields before assigning to user slots.
    // Remove a forwarding read only when its destination has no unsafe uses.
    for (to, expr) in assignments.into_iter().rev() {
        match &expr.kind {
            ExprKind::Scope { value, .. } if matches!(expr.ty, Type::List(_)) && reads[to] == 0 => {
                if let ExprKind::Local(i) = value.kind
                    && f.locals[i] == expr.ty
                {
                    reads[i] -= 1;
                }
            }
            ExprKind::Field(receiver, _)
                if matches!(receiver.ty, Type::Tuple(_))
                    && (expr.ty == Type::Str
                        || matches!(expr.ty, Type::List(_)) && reads[to] == 0) =>
            {
                if let ExprKind::Local(i) = receiver.kind
                    && f.locals[i] == receiver.ty
                {
                    reads[i] -= 1;
                }
            }
            ExprKind::Call(id, args)
                if reads[to] == 0 && matches!(expr.ty, Type::Tuple(_)) && ids.contains(id) =>
            {
                calls.insert(std::ptr::from_ref(args));
            }
            _ => {}
        }
    }
}

pub(super) fn parsers(
    m: &Module,
    resources: &HashSet<Type>,
    repr: &HashSet<usize>,
    calls: &mut HashSet<*const CallArgs>,
) -> HashSet<usize> {
    let mut candidates = HashSet::new();
    for (id, f) in m.functions.iter().enumerate() {
        if matches!(
            m.types.payload(f.returns).unwrap_or(f.returns),
            Type::Tuple(_) | Type::Class(_)
        ) && f.params.last().is_some_and(|&s| f.locals[s] == Type::Str)
            && function_source_frame(m, repr, id).is_none()
            && f.params.iter().all(|&p| !resources.contains(&f.locals[p]))
        {
            candidates.insert(id);
        }
    }
    if candidates.is_empty() {
        return HashSet::new();
    }
    let tables = fixed_tables(m);
    candidates.retain(|&id| {
        let mut proof = Proof {
            m,
            tables: &tables,
            budget: 256,
            splits: 0,
        };
        proof.pure(id, true) && proof.splits > 0
    });
    let lists = candidates
        .extract_if(|&id| list_record(m, m.functions[id].returns))
        .collect::<HashSet<_>>();
    if !lists.is_empty() {
        for f in m.functions.iter().chain([&m.entry]) {
            private_calls(f, &lists, calls);
        }
    }
    candidates
}

impl Emitter<'_, '_> {
    /// Only the proven call site shares its result. All other callers still
    /// get fresh tuples and lists, including calls through a function value.
    pub(super) fn private_label_call(
        &mut self,
        id: usize,
        inputs: &[&Value],
        args: &CallArgs,
        ty: Type,
    ) -> Value {
        let name = self.output.function_ref(self.module, id);
        let key = format!("ptr @{name}, ptr {}", inputs.last().unwrap().operand);
        let hit = self.instruction(format!("call i64 @imre_label_lookup({key})"));
        let ready = self.instruction(format!("icmp ne i64 {hit}, 0"));
        let (start, miss, end) = (self.body.current.clone(), self.label(), self.label());
        self.branch(&ready, &end, &miss);
        self.start(&miss);
        let value = self.user_call(id, ty, inputs, false, args.site.fixed());
        let fresh = self.instruction(format!("ptrtoint ptr {} to i64", value.operand));
        self.line(format!("call void @imre_label_store({key}, i64 {fresh})"));
        self.forget(&value);
        let slow = self.body.current.clone();
        self.jump(&end);
        self.start(&end);
        let word = self.instruction(format!("phi i64 [{hit}, %{start}], [{fresh}, %{slow}]"));
        let operand = self.instruction(format!("inttoptr i64 {word} to ptr"));
        self.owned(Value {
            ty,
            operand,
            small_integer: false,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn share_decimal_labels_only_when_identity_is_unobserved() {
        let src = "def label(n: int) -> str:\n    return str(n)\n";
        let repeated = |body: &str| {
            crate::compile(&format!("{src}{body}"), &crate::CompileOptions::default())
                .unwrap()
                .contains("call ptr @imre_int_str_repeated(")
        };
        assert!(repeated("print(label(10))"));
        assert!(!repeated("print(label(10) is label(10))"));
    }

    #[test]
    fn cache_list_results_only_at_private_unpacking_sites() {
        let source = include_str!("../../../../tests/fixtures/tuple_keys/parsed_fields.py");
        let sites = |src: &str| {
            crate::compile(src, &crate::CompileOptions::default())
                .unwrap()
                .matches("call i64 @imre_label_lookup(")
                .count()
        };
        assert_eq!(sites(source), 1);
        for change in [
            "return fields",
            "alias = fields\n    alias.clear()\n    return [tag] + fields",
            "boxed = [fields]\n    boxed[0].append(tag)\n    return [tag] + fields",
            "aliases = (fields for _ in range(2))\n    for alias in aliases:\n        alias.append(tag)\n    return [tag] + fields",
            "print(fields is fields)\n    return [tag] + fields",
        ] {
            assert_eq!(sites(&source.replace("return [tag] + fields", change)), 0);
        }
        assert_eq!(
            sites(&source.replace("frozenset({\"short\", \"名\"})", "{\"short\", \"名\"}")),
            0
        );
    }

    #[test]
    fn share_only_immutable_results_of_deterministic_parsers() {
        let cached = |src: &str| {
            crate::compile(src, &crate::CompileOptions::default())
                .unwrap()
                .contains("call i64 @imre_label_lookup(")
        };
        let source = include_str!("../../../../tests/fixtures/tuple_keys/parsed_records.py");
        assert!(cached(source));
        assert!(!cached(&source.replace("frozen=True", "frozen=False")));
        assert!(!cached(&format!(
            "{source}\nReader.ALIASES['e'] = 'west'\n"
        )));
        assert!(!cached(
            &source.replace("return Region", "print(text)\n        return Region")
        ));
        assert!(!cached(
            &source.replace("return None", "return Site(Region(''), '')")
        ));
        assert!(!cached(&format!(
            "{source}\nprint(first.region is first.region)\n"
        )));
        assert!(!cached(
            "from typing import TextIO
class Reader:
    file: TextIO
    def __init__(self, file: TextIO):
        self.file = file
    def parse(self, line: str) -> tuple[str,str]:
        xs = line.split('-')
        return xs[0], xs[1]
"
        ));
    }
}
