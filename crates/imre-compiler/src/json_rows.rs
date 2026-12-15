//! Optimize private JSON rows while keeping observable reads and errors in place.
use crate::ir::{self, Builtin, DocumentOp, Expr, ExprKind, Module, Node, Statement, Type};
use crate::types::Types;
use std::collections::{HashMap, HashSet};

pub(crate) fn specialize(module: &mut Module) {
    let types = &module.types;
    for f in &mut module.functions {
        bind_scalar_fields(f, types);
        // Require one empty initializer, one insertion site, and one encoder.
        // Neither the accumulator nor the encoder's capture can expose a row.
        if !f
            .locals
            .iter()
            .any(|&ty| matches!(types.mapping(ty), Some((Type::Str, Type::Dict(_)))))
        {
            continue;
        }
        let mut captures = HashMap::new();
        let mut empty = HashSet::new();
        let (reads, writes) = f.local_uses();
        ir::walk_nodes(&f.body, &mut |node, _| {
            if let Node::Statement(Statement::Assign(slot, expr)) = node
                && matches!(&expr.kind, ExprKind::Dict(items) if items.is_empty())
                && matches!(types.mapping(expr.ty), Some((Type::Str, Type::Dict(_))))
                && reads[*slot] == 2
                && writes[*slot] == 1
            {
                empty.insert(*slot);
            }
            if let Node::Expression(expr) = node
                && let ExprKind::Scope { body, value, clear } = &expr.kind
                && let ExprKind::Builtin(Builtin::JsonDumps(_) | Builtin::JsonDump(_), args) =
                    &value.kind
                && let ExprKind::Local(temp) = args[0].kind
                && let Some(Statement::Assign(to, init)) = body.first()
                && temp == *to
                && clear.contains(to)
                && writes[temp] == 2
                && reads[temp] == 1
                && let ExprKind::Local(table) = init.kind
            {
                captures.insert(table, temp);
            }
        });
        captures.retain(|slot, _| empty.contains(slot));
        if captures.is_empty() {
            continue;
        }
        let mut packed = HashMap::new();
        ir::rewrite_statements(&mut f.body, &mut |stmt| {
            if let Statement::SetItem(_, receiver, _, value) = stmt
                && let ExprKind::Local(slot) = receiver.kind
                && let Some(&temp) = captures.get(&slot)
                && pack_row(value, types)
            {
                let ty = types.dict(Type::Str, value.ty);
                packed.insert(slot, ty);
                packed.insert(temp, ty);
            }
        });
        for (&slot, &ty) in &packed {
            f.locals[slot] = ty;
        }
        ir::rewrite_statements(&mut f.body, &mut |stmt| {
            if let Statement::Assign(slot, expr) = stmt
                && let Some(&ty) = packed.get(slot)
            {
                expr.ty = ty;
            }
        });
        ir::walk_expressions_mut(&mut f.body, &mut |expr| {
            if let ExprKind::Local(slot) = expr.kind
                && let Some(&ty) = packed.get(&slot)
            {
                expr.ty = ty;
            }
            if let ExprKind::Builtin(Builtin::JsonDumps(schema) | Builtin::JsonDump(schema), args) =
                &mut expr.kind
                && let ExprKind::Local(slot) = args[0].kind
                && let Some(&ty) = packed.get(&slot)
            {
                *schema = ty;
            }
        });
    }
}

/// An immutable object parameter roots the entire arena through the last
/// use. Keep the index for fields read only by scalar projections. Lookup
/// still checks for missing keys immediately. Type checks stay at each use.
fn bind_scalar_fields(f: &mut ir::Function, types: &Types) {
    if !f.params.iter().any(|&p| f.locals[p] == Type::JsonObject) {
        return;
    }
    let (mut reads, writes) = f.local_uses();
    ir::walk_nodes(&f.body, &mut |node, _| {
        if let Node::Expression(e) = node
            && let ExprKind::Builtin(Builtin::JsonSelect(path), args) = &e.kind
            && path.is_empty()
            && let ExprKind::Local(slot) = args[0].kind
            && matches!(
                types.payload(e.ty).unwrap_or(e.ty),
                Type::Str | Type::Int | Type::Bool | Type::Float
            )
        {
            reads[slot] -= 1;
        }
    });
    let mut bindings = HashMap::new();
    ir::rewrite_statements(&mut f.body, &mut |stmt| {
        let Statement::Assign(slot, e) = stmt else {
            return;
        };
        if writes[*slot] != 1 || reads[*slot] != 0 || f.locals[*slot] != Type::JsonValue {
            return;
        }
        let ExprKind::Builtin(op, args) = &mut e.kind else {
            return;
        };
        let (key, required) = match (&*op, args.as_slice()) {
            (Builtin::JsonSelect(path), [_]) if path.len() == 1 => (&path[0], true),
            (Builtin::JsonGet { key: Some(key), .. }, [_, default])
                if matches!(default.kind, ExprKind::None) =>
            {
                (key, false)
            }
            _ => return,
        };
        if let ExprKind::Local(root) = args[0].kind
            && f.locals[root] == Type::JsonObject
            && f.params.contains(&root)
            && writes[root] == 1
        {
            *op = Builtin::JsonFieldIndex {
                key: key.clone(),
                required,
            };
            args.truncate(1);
            e.ty = Type::Int;
            f.locals[*slot] = Type::Int;
            bindings.insert(*slot, root);
        }
    });
    if bindings.is_empty() {
        return;
    }
    ir::walk_expressions_mut(&mut f.body, &mut |e| {
        if let ExprKind::Builtin(op @ Builtin::JsonSelect(_), args) = &mut e.kind
            && let ExprKind::Local(slot) = args[0].kind
            && let Some(&root) = bindings.get(&slot)
        {
            *op = Builtin::JsonProjectIndex;
            args[0].ty = Type::Int;
            args.insert(0, Expr::local(root, Type::JsonObject));
        }
    });
}

/// Values are evaluated once in display order. Only distinct constant keys
/// can become field metadata. A spread or repeated key retains its mapping.
fn pack_row(expr: &mut Expr, types: &Types) -> bool {
    if let ExprKind::Scope { value, .. } = &mut expr.kind {
        if !pack_row(value, types) {
            return false;
        }
        expr.ty = value.ty;
        return true;
    }
    let ExprKind::Dict(items) = &mut expr.kind else {
        return false;
    };
    let mut keys = HashSet::new();
    if !items.iter().all(|item|
        matches!(&item.key, Some(Expr { kind: ExprKind::Str(name), .. }) if keys.insert(name))
    ) {
        return false;
    }
    let (names, fields): (_, Vec<_>) = std::mem::take(items)
        .into_iter()
        .map(|item| {
            let ExprKind::Str(name) = item.key.unwrap().kind else {
                unreachable!()
            };
            let mut field = item.value;
            unbox(&mut field, types);
            (name, field)
        })
        .unzip();
    expr.ty = types.json_row(names, fields.iter().map(|v| v.ty).collect());
    expr.kind = ExprKind::Tuple(fields);
    true
}

/// Keep optional guards and scope cleanup at the original evaluation point.
/// Other document operations can read mutable containers or raise, so retain them.
fn unbox(value: &mut Expr, types: &Types) {
    use DocumentOp::{FromBool, FromFloat, FromInt, FromStr, Null, WrapMap};
    match &mut value.kind {
        ExprKind::Builtin(Builtin::Document(op), args) if args.len() == 1 => {
            if matches!(op, FromStr | FromInt | FromFloat | FromBool | Null)
                || (matches!(op, WrapMap) && pack_row(&mut args[0], types))
            {
                *value = args.pop().unwrap();
            }
        }
        ExprKind::Scope { value: result, .. } => {
            unbox(result, types);
            value.ty = result.ty;
        }
        ExprKind::Conditional(_, yes, no)
            if matches!(&yes.kind, ExprKind::Builtin(Builtin::Document(Null), args)
                if matches!(args.as_slice(), [Expr { kind: ExprKind::None, .. }]))
                && matches!(&no.kind, ExprKind::Builtin(Builtin::Document(FromStr | FromInt | FromBool | FromFloat), args)
                    if args.len() == 1) =>
        {
            unbox(no, types);
            value.ty = types.optional(no.ty);
            **yes = Expr::absent(value.ty);
            let payload = std::mem::replace(no, Box::new(Expr::none()));
            **no = Expr {
                ty: value.ty,
                kind: ExprKind::Present(payload),
            };
        }
        _ => {}
    }
}

#[test]
fn bind_fields_only_for_stable_roots_and_scalar_consumers() {
    let source = include_str!("../../../tests/fixtures/json_records/indexed_fields.py");
    for plain_native in [false, true] {
        let options = crate::CompileOptions {
            plain_native,
            ..Default::default()
        };
        let llvm = crate::compile(source, &options).unwrap();
        // Two in read and four in scalars. rebind and alias need ordinary views.
        let binds = llvm.matches("call i64 @imre_json_field_index(").count();
        assert_eq!(binds, if plain_native { 0 } else { 6 });
    }
}

#[test]
fn only_private_unique_field_displays_avoid_a_second_dictionary() {
    let source = r#"import json
def report() -> str:
    rows: dict[str, dict[str, int]] = {}
    rows['x'] = {'a': 1, 'b': 2}
    return json.dumps(rows)
print(report())
"#;
    let dictionaries = |source: &str, plain_native| {
        let options = crate::CompileOptions {
            plain_native,
            ..Default::default()
        };
        crate::compile(source, &options)
            .unwrap()
            .matches("call ptr @imre_dict_new(")
            .count()
    };
    assert_eq!(dictionaries(source, false), 1);
    assert_eq!(dictionaries(source, true), 2);
    assert_eq!(dictionaries(&source.replace("'b'", "'a'"), false), 2);
    let alias = source.replace(
        "    return",
        "    row = rows['x']\n    row['a'] = 3\n    return",
    );
    assert_eq!(dictionaries(&alias, false), 2);
}
