//! Pass the fields of a short tuple straight to a reader when all observations
//! can use those fields. Keep the original callee if the tuple could escape.

use std::collections::HashMap;

use crate::ir::{self, Builtin, CallArgs, Expr, ExprKind, Function, Module, TUPLE_PROBE_ARITY};

const REQUEST_LIMIT: usize = 32;

/// Local operands need no evaluation between field reads or cleanup on failure.
/// Tuple literals already share storage, including the identity of heap numbers.
fn dynamic_fields(args: &CallArgs) -> Option<&[Expr]> {
    if let [value] = &*args.values
        && let ExprKind::Builtin(Builtin::RecordView, view) = &value.kind
        && let [tuple] = &**view
        && let ExprKind::Tuple(fields) = &tuple.kind
        && TUPLE_PROBE_ARITY.contains(&fields.len())
        && fields.iter().all(|e| matches!(e.kind, ExprKind::Local(_)))
    {
        Some(fields)
    } else {
        None
    }
}

fn unpack(args: &mut CallArgs, fields: Vec<Expr>) {
    args.order = (0..fields.len()).collect();
    args.values = fields;
}

// Resolve branches that select an assignment after substituting the known
// arity. Do this in typed IR so ownership analysis can see a single definition.
fn simplify_selections(f: &mut Function) {
    use ir::Statement;
    use ruff_python_ast::{CmpOp, UnaryOp};

    fn constant_test(e: &Expr) -> Option<bool> {
        match &e.kind {
            ExprKind::Bool(b) => Some(*b),
            ExprKind::Unary(UnaryOp::Not, arg) => Some(!constant_test(arg)?),
            ExprKind::Builtin(Builtin::Bool, args) => constant_test(&args[0]),
            ExprKind::Compare(args, ops) if let ([a, b], [op]) = (&**args, &**ops) => {
                let (a, b) = (a.tagged_integer_literal()?, b.tagged_integer_literal()?);
                Some(match op {
                    CmpOp::Eq => a == b,
                    CmpOp::NotEq => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::LtE => a <= b,
                    CmpOp::Gt => a > b,
                    CmpOp::GtE => a >= b,
                    _ => return None,
                })
            }
            _ => None,
        }
    }

    ir::rewrite_statements(&mut f.body, &mut |s| {
        if let Statement::If(test, yes, no) = s
            && let Some(choose_yes) = constant_test(test)
        {
            let live = if choose_yes { yes } else { no };
            if matches!(live.as_slice(), [Statement::Assign(..)]) {
                *s = live.pop().unwrap();
            }
        }
    });

    // The new scalar parameters are never rebound. Forward a copy when its
    // sole use is an expression read dominated by this assignment.
    let once = f.single_use_locals();
    for i in (1..f.body.len()).rev() {
        if let Statement::Assign(dst, value) = &f.body[i - 1]
            && let ExprKind::Local(src) = value.kind
            && once[*dst]
            && f.params.contains(&src)
            && f.locals[*dst] == f.locals[src]
        {
            let dst = *dst;
            let mut forwarded = false;
            ir::walk_expressions_mut(&mut f.body[i..=i], &mut |e| {
                if matches!(e.kind, ExprKind::Local(s) if s == dst) {
                    e.kind = ExprKind::Local(src);
                    forwarded = true;
                }
            });
            if forwarded {
                f.body.remove(i - 1);
            }
        }
    }
}

#[derive(Default)]
struct Readers {
    /// A failed or in-progress request has no variant. Recursive forwarding
    /// therefore keeps its original signature.
    ids: HashMap<(usize, usize), Option<usize>>,
    variants: Vec<(usize, Function)>,
}

impl Readers {
    fn request(&mut self, module: &Module, id: usize, arity: usize) -> Option<usize> {
        if let Some(&variant) = self.ids.get(&(id, arity)) {
            return variant;
        }
        let original = module.functions.get(id)?;
        let &[pack] = original.params.as_slice() else {
            return None;
        };
        let item = module.types.var_tuple_element(original.locals[pack])?;
        // Bound total code growth and recursion through forwarding. Preserve
        // the ordinary order of final drops for resource-bearing fields.
        if self.ids.len() >= REQUEST_LIMIT || !module.types.asdict_scalar(item) {
            return None;
        }
        self.ids.insert((id, arity), None);
        let mut remaining = 256;
        // A tuple display has its own literal root. Cloning its site, or
        // making its last operand constant, can change tuple identity.
        if !ir::all_nodes(&original.body, &mut |node, _| {
            remaining -= 1;
            remaining >= 0
                && !matches!(node,
                ir::Node::Expression(Expr { kind: ExprKind::Tuple(items), .. }) if !items.is_empty())
        }) || original.local_uses().1[pack] != 1
        {
            return None;
        }
        let mut f = original.clone();
        f.params = (f.locals.len()..f.locals.len() + arity).collect();
        f.locals.resize(f.locals.len() + arity, item);
        let fields: Vec<_> = f.params.iter().map(|&s| Expr::local(s, item)).collect();
        let is_pack = |e: &Expr| matches!(e.kind, ExprKind::Local(i) if i == pack);
        ir::walk_expressions_mut(&mut f.body, &mut |e| match &mut e.kind {
            ExprKind::Builtin(Builtin::Bool, args) if is_pack(&args[0]) => {
                e.kind = ExprKind::Bool(arity != 0);
            }
            ExprKind::Builtin(Builtin::Len, args) if is_pack(&args[0]) => *e = Expr::integer(arity),
            ExprKind::Builtin(Builtin::TupleIndex, args)
                if is_pack(&args[0])
                    && let Some(i) = args[1].tagged_integer_literal() =>
            {
                let index = if i < 0 { arity as i64 + i } else { i };
                if let Some(field) = usize::try_from(index).ok().and_then(|i| fields.get(i)) {
                    *e = field.clone();
                }
            }
            ExprKind::Builtin(Builtin::StringJoin, args) if is_pack(&args[1]) => {
                // The existing join borrows small fixed tuples on the stack.
                args[1] = Expr {
                    ty: module.types.tuple(vec![item; arity]),
                    kind: ExprKind::Tuple(fields.clone()),
                };
            }
            ExprKind::Call(target, args)
                if let [arg] = &*args.values
                    && is_pack(arg)
                    && let Some(variant) = self.request(module, *target, arity) =>
            {
                *target = variant;
                unpack(args, fields.clone());
            }
            _ => {}
        });
        simplify_selections(&mut f);
        if f.local_uses().0[pack] != 0 {
            return None;
        }

        let variant = module.functions.len() + self.variants.len();
        self.variants.push((id, f));
        self.ids.insert((id, arity), Some(variant));
        Some(variant)
    }
}

pub(crate) fn scalarize_arguments(module: &mut Module) -> Vec<usize> {
    if !module.functions.iter().any(|f| {
        matches!(*f.params, [s]
        if module.types.var_tuple_element(f.locals[s]).is_some())
    }) {
        return vec![];
    }
    let mut readers = Readers::default();
    for f in module.functions.iter().chain([&module.entry]) {
        ir::walk_expressions(&f.body, &mut |e| {
            if let ExprKind::Call(target, args) = &e.kind
                && let Some(fields) = dynamic_fields(args)
            {
                readers.request(module, *target, fields.len());
            }
        });
    }
    if readers.variants.is_empty() {
        return vec![];
    }
    let mut origins = Vec::new();
    for (id, f) in readers.variants {
        if !module.source_frames.is_empty() {
            // A variant enters the same Python frame. Keep main's entry last.
            let frame = module.source_frames[id].clone();
            module.source_frames.insert(module.functions.len(), frame);
        }
        module.functions.push(f);
        origins.push(id);
    }
    for f in module.functions.iter_mut().chain([&mut module.entry]) {
        ir::walk_expressions_mut(&mut f.body, &mut |e| {
            if let ExprKind::Call(target, args) = &mut e.kind
                && let Some(fields) = dynamic_fields(args)
                && let Some(&Some(id)) = readers.ids.get(&(*target, fields.len()))
            {
                *target = id;
                let fields = fields.to_vec();
                unpack(args, fields);
            }
        });
    }
    origins
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Node, Type};

    fn lower(source: &str) -> Module {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        crate::frontend::lower(&graph).unwrap()
    }

    #[test]
    fn known_arity_can_read_the_selected_field_without_an_owned_local() {
        let mut module = lower(
            "def size(*fields: bytes) -> int:
    if not fields:
        key = b''
    elif len(fields) >= 2:
        key = b'multiple'
    else:
        key = fields[0]
    return len(key)
def one(s: bytes) -> int: return size(s)
one(b'x')
",
        );
        assert_eq!(scalarize_arguments(&mut module).len(), 1);
        let variant = module.functions.last().unwrap();
        let [ir::Statement::Return(e)] = &*variant.body else {
            panic!("the selected local was not forwarded");
        };
        assert!(matches!(&e.kind, ExprKind::Builtin(Builtin::Len, args)
            if matches!(args[0].kind, ExprKind::Local(s) if s == variant.params[0])));
    }

    #[test]
    fn conditional_reassignment_keeps_the_selected_local() {
        let mut module = lower(
            "def pick(*fields: str) -> str:
    if len(fields) == 1:
        value = fields[0]
    else:
        value = 'many'
    if not value:
        value = 'missing'
    return value
def one(s: str) -> str: return pick(s)
one('')
",
        );
        assert_eq!(scalarize_arguments(&mut module).len(), 1);
        let variant = module.functions.last().unwrap();
        assert!(matches!(variant.body[0], ir::Statement::Assign(..)));
        assert!(matches!(variant.body[1], ir::Statement::If(..)));
        crate::verify::module(&module).unwrap();
    }

    #[test]
    fn variants_still_enter_their_python_frames() {
        let mut module = lower(include_str!(
            "../../../../tests/fixtures/calls/recursion_boundary.py"
        ));
        assert!(!module.source_frames.is_empty());
        assert_eq!(scalarize_arguments(&mut module).len(), 2);
        crate::verify::module(&module).unwrap();
    }

    #[test]
    fn trailing_local_arguments_need_no_temporary_owners() {
        let module = lower(
            "def length(*parts: str) -> int: return len(parts)\n\
             def size(a: str, b: str) -> int: return length(a, b)\nsize('x', 'y')\n",
        );
        let caller = &module.functions[1];
        let (_, writes) = caller.local_uses();
        assert_eq!(writes.iter().sum::<usize>(), caller.params.len());
    }

    #[test]
    fn forwarding_fields_only_reconstructs_a_tuple_for_a_borrowed_join() {
        let mut module = lower(
            r#"
def row(*fields: str) -> str:
    if len(fields) == 1:
        return fields[-1]
    return ",".join(x for x in fields)

def relay(*fields: str) -> str:
    return row(*fields)

def check(x: str) -> None:
    print(relay(x), relay(x, x))

check("header")
"#,
        );
        let count = module.functions.len();
        assert_eq!(scalarize_arguments(&mut module).len(), 4);
        crate::verify::module(&module).unwrap();
        for function in &module.functions[count..] {
            assert!(
                function
                    .params
                    .iter()
                    .all(|&p| function.locals[p] == Type::Str)
            );
            ir::walk_nodes(&function.body, &mut |node, parent| {
                if let Node::Expression(e) = node {
                    assert!(!matches!(e.ty, Type::VarTuple(_)));
                    if matches!(e.ty, Type::Tuple(_)) {
                        assert!(matches!(
                            parent.map(|e| &e.kind),
                            Some(ExprKind::Builtin(Builtin::StringJoin, _))
                        ));
                    }
                }
            });
        }
    }

    #[test]
    fn unproven_reads_and_tuple_identity_keep_the_original_call() {
        for (ty, result) in [
            ("tuple[str, ...]", "items"),
            ("str", "items[1]"),
            ("str", "items[len(items[0])]"),
            ("tuple[str]", "('literal',)"),
            ("tuple[int]", "(len(items),)"),
        ] {
            let mut module = lower(&format!(
                "def read(items: tuple[str, ...]) -> {ty}:\n    return {result}\n\
                 def entry(x: str) -> {ty}:\n    return read((x,))\nentry('one')\n"
            ));
            assert!(scalarize_arguments(&mut module).is_empty());
        }
    }

    #[test]
    fn code_growth_is_bounded_across_many_small_readers() {
        use std::fmt::Write as _;
        let mut source = String::new();
        for i in 0..=REQUEST_LIMIT {
            writeln!(
                source,
                "def count{i}(*items: str) -> int:\n    return len(items)"
            )
            .unwrap();
        }
        source.push_str("def entry(x: str) -> None:\n");
        for i in 0..=REQUEST_LIMIT {
            writeln!(source, "    print(count{i}(x))").unwrap();
        }
        source.push_str("entry('one')\n");
        let mut module = lower(&source);
        assert_eq!(scalarize_arguments(&mut module).len(), REQUEST_LIMIT);
        crate::verify::module(&module).unwrap();
    }
}
