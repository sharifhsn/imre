//! Closed source namespaces. Leave every initializer in the normal module graph.
use super::*;
use indexmap::IndexMap;

fn named(expr: &ast::Expr, expected: &str) -> bool {
    expr.as_name_expr().is_some_and(|n| n.id == expected)
}

fn method<'a>(expr: &'a ast::Expr, name: &str) -> Option<(&'a ast::Expr, &'a [ast::Expr])> {
    let call = expr.as_call_expr()?;
    let attr = call.func.as_attribute_expr()?;
    (attr.attr.as_str() == name && call.arguments.keywords.is_empty())
        .then_some((&attr.value, &call.arguments.args))
}

fn strings(expr: &ast::Expr) -> Option<Vec<&str>> {
    expr.as_list_expr()?
        .elts
        .iter()
        .map(|item| Some(item.as_string_literal_expr()?.value.to_str()))
        .collect()
}

/// A single filtered reverse lookup over the module namespace. The iteration
/// variables are local to the comprehension. No live globals view escapes.
fn public_int_lookup(expr: &ast::Expr) -> Option<()> {
    let ast::Expr::DictComp(comp) = expr else {
        return None;
    };
    let [gen_] = comp.generators.as_ref() else {
        return None;
    };
    let (ns, []) = method(&gen_.iter, "items")? else {
        return None;
    };
    let globals = ns.as_call_expr()?;
    let [ast::Expr::Name(key), ast::Expr::Name(value)] =
        gen_.target.as_tuple_expr()?.elts.as_slice()
    else {
        return None;
    };
    let [ast::Expr::BoolOp(filter)] = gen_.ifs.as_slice() else {
        return None;
    };
    let [ast::Expr::Call(test), ast::Expr::UnaryOp(exclusion)] = filter.values.as_slice() else {
        return None;
    };
    let [subject, class] = test.arguments.args.as_ref() else {
        return None;
    };
    let (text, [ast::Expr::StringLiteral(prefix)]) = method(&exclusion.operand, "startswith")?
    else {
        return None;
    };
    let (key, value) = (key.id.as_str(), value.id.as_str());
    (!gen_.is_async
        && key != value
        && ![key, value]
            .iter()
            .any(|n| matches!(*n, "int" | "isinstance"))
        && named(&globals.func, "globals")
        && globals.arguments.is_empty()
        && named(comp.key.as_deref()?, value)
        && named(&comp.value, key)
        && filter.op == ast::BoolOp::And
        && named(&test.func, "isinstance")
        && test.arguments.keywords.is_empty()
        && named(subject, value)
        && named(class, "int")
        && exclusion.op == ast::UnaryOp::Not
        && named(text, key)
        && prefix.value.to_str() == "_")
        .then_some(())
}

/// Only preceding, unique literal stores contribute. An equal integer updates
/// its value in place without moving the key. Booleans need separate handling.
pub(crate) fn integer_names(body: &[ast::Stmt], at: usize) -> Option<IndexMap<i64, &str>> {
    public_int_lookup(module_value(body.get(at)?)?)?;
    let mut keys = IndexMap::new();
    let mut seen = HashSet::new();
    for (i, stmt) in body[..at].iter().enumerate() {
        if i == 0 && matches!(stmt, ast::Stmt::Expr(e) if e.value.is_string_literal_expr()) {
            continue;
        }
        let ast::Stmt::Assign(assign) = stmt else {
            return None;
        };
        let name = value_name(stmt)?;
        if !seen.insert(name) || matches!(name, "globals" | "isinstance" | "int" | "__builtins__") {
            return None;
        }
        match assign.value.as_ref() {
            ast::Expr::NumberLiteral(n) => {
                let ast::Number::Int(value) = &n.value else {
                    return None;
                };
                if !name.starts_with('_') {
                    keys.insert(value.as_i64()?, name);
                }
            }
            ast::Expr::StringLiteral(_) => {}
            other => {
                strings(other)?;
            }
        }
    }
    Some(keys)
}

/// Prove the final __all__ of a newly loaded module. No source code runs here.
/// Only a fresh literal list and direct extensions from known dicts qualify.
fn exports(body: &[ast::Stmt]) -> Option<Vec<String>> {
    let mut all = None;
    let mut maps = HashMap::new();
    let mut ints = HashSet::new();
    let mut defined = HashSet::new();
    for (i, stmt) in body.iter().enumerate() {
        let name = match stmt {
            ast::Stmt::Expr(e) if i == 0 && e.value.is_string_literal_expr() => continue,
            ast::Stmt::Expr(e) => {
                let (owner, [source]) = method(&e.value, "extend")? else {
                    return None;
                };
                let (mapping, []) = method(source, "values")? else {
                    return None;
                };
                if !named(owner, "__all__") {
                    return None;
                }
                let items: &IndexMap<i64, &str> = maps.get(mapping.as_name_expr()?.id.as_str())?;
                let list: &mut Vec<&str> = all.as_mut()?;
                list.extend(items.values().copied());
                continue;
            }
            ast::Stmt::Assign(assign) => {
                let name = value_name(stmt)?;
                let rhs = assign.value.as_ref();
                if name == "__all__" {
                    all = Some(strings(rhs)?);
                } else if matches!(rhs, ast::Expr::DictComp(_)) {
                    maps.insert(name, integer_names(body, i)?);
                } else if let ast::Expr::Dict(dict) = rhs {
                    for item in &dict.items {
                        item.key.as_ref()?.as_string_literal_expr()?;
                        if !ints.contains(item.value.as_name_expr()?.id.as_str()) {
                            return None;
                        }
                    }
                } else if let ast::Expr::NumberLiteral(n) = rhs {
                    if !matches!(n.value, ast::Number::Int(_)) {
                        return None;
                    }
                    ints.insert(name);
                } else if !literal_export(rhs) {
                    return None;
                }
                name
            }
            ast::Stmt::FunctionDef(f)
                if f.decorator_list.is_empty()
                    && f.type_params.is_none()
                    && f.parameters
                        .iter_non_variadic_params()
                        .all(|p| p.default.is_none())
                    && f.name.as_str() != "__all__" =>
            {
                f.name.as_str()
            }
            _ => return None,
        };
        if !defined.insert(name) || matches!(name, "__getattr__" | "__builtins__") {
            return None;
        }
    }
    Some(all?.into_iter().map(str::to_owned).collect())
}

impl Loader<'_> {
    pub(super) fn import_star(
        &mut self,
        id: ModuleId,
        name: &str,
        import: &ast::StmtImportFrom,
    ) -> Result<(), String> {
        let unsupported = "wildcard imports require runtime binding";
        if import.level != 0
            || name.contains('.')
            || self.by_name.contains_key(name)
            || self.intrinsic_module(name, Some(&import.names))?.is_some()
        {
            return Err(unsupported.into());
        }
        let target = self.load_module(name)?;
        let provider = &self.modules[target];
        if provider.is_package
            || provider.bundled
            || provider.archive.is_some()
            || !provider.rebound_values.is_empty()
        {
            return Err(unsupported.into());
        }
        let names = exports(&provider.parsed.syntax().body).ok_or(unsupported)?;
        for member in names {
            let binding = self.modules[target].export(&member).ok_or_else(|| {
                format!("module {name:?} has no static binding {member:?} listed in __all__")
            })?;
            if !matches!(binding, Binding::Value(_) | Binding::Definition(_))
                || self.modules[id].bindings.contains_key(&member)
            {
                return Err(unsupported.into());
            }
            self.bind(id, &member, binding, import)?;
        }
        Ok(())
    }
}
