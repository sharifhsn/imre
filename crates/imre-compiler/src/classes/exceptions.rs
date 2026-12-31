//! Resolve exception identities independently of ordinary class storage.
//! A user class can carry one sealed record layout and multiple marker bases.
use super::*;
use crate::types::NamedException;

pub(crate) const FIRST_USER_EXCEPTION: u32 = 256;

pub(super) fn alias(
    graph: &SourceGraph,
    module: usize,
    value: &ast::Expr,
    ids: &HashMap<DefinitionId, u32>,
) -> Option<ExceptionAlias> {
    match graph.resolve(module, value) {
        Some(Binding::Definition(def)) if ids.contains_key(&def) => {
            Some(ExceptionAlias::Named(def))
        }
        None => value.as_name_expr().and_then(|n| {
            let kind = crate::frontend::exception_kind(n.id.as_str())?;
            Some(ExceptionAlias::Builtin {
                kind,
                name: imre_ast::exceptions::Kind::try_from_raw(kind)?
                    .name()
                    .into(),
            })
        }),
        _ => None,
    }
}

/// Only a resolved ClassVar[type[Exception]] represents this static alias;
/// ordinary annotated fields remain part of the instance layout.
pub(super) fn constructor_annotation(graph: &SourceGraph, module: usize, ann: &ast::Expr) -> bool {
    let ast::Expr::Subscript(outer) = ann else {
        return false;
    };
    let ast::Expr::Subscript(inner) = outer.slice.as_ref() else {
        return false;
    };
    graph.resolve_type(module, &outer.value) == Some(Binding::Intrinsic(Intrinsic::ClassVar))
        && inner.value.as_name_expr().is_some_and(|v| v.id == "type")
        && graph.resolve_type(module, &inner.value).is_none()
        && inner
            .slice
            .as_name_expr()
            .is_some_and(|v| v.id == "Exception" || v.id == "BaseException")
        && graph.resolve_type(module, &inner.slice).is_none()
}

/// Direct subclasses of these builtins inherit BaseException.__new__'s
/// positional tuple and have no extra payload or constructor conversion.
/// Prove that the only initializer effect is a store of the bound integer
/// parameter into the sole declared slot, independent of all three names.
fn positional_payload(
    graph: &SourceGraph,
    definition: DefinitionId,
    node: &ast::StmtClassDef,
) -> bool {
    let module = definition.module;
    let Some(bases) = &node.arguments else {
        return false;
    };
    if !matches!(bases.args.as_ref(), [base]
        if ["RuntimeError", "ValueError", "Exception"].iter()
            .any(|name| graph.reads_builtin(module, base, name)))
        || !bases.keywords.is_empty()
        || node.type_params.is_some()
        || !node.decorator_list.is_empty()
    {
        return false;
    }
    let body = match node.body.as_slice() {
        [ast::Stmt::Expr(doc), rest @ ..] if doc.value.is_string_literal_expr() => rest,
        body => body,
    };
    let [
        ast::Stmt::Assign(slots),
        ast::Stmt::AnnAssign(field),
        ast::Stmt::FunctionDef(init),
    ] = body
    else {
        return false;
    };
    let ast::Expr::Tuple(items) = slots.value.as_ref() else {
        return false;
    };
    let ast::Expr::Subscript(annotation) = field.annotation.as_ref() else {
        return false;
    };
    let int = |expr: &ast::Expr| {
        expr.as_name_expr().is_some_and(|n| n.id == "int")
            && graph.resolve_type(module, expr).is_none()
    };
    let p = &init.parameters;
    let mut positional = p.posonlyargs.iter().chain(&p.args);
    let (Some(receiver), Some(value), None) =
        (positional.next(), positional.next(), positional.next())
    else {
        return false;
    };
    let [ast::Stmt::Assign(store)] = init.body.as_slice() else {
        return false;
    };
    let Some(name) = field.target.as_name_expr().map(|n| n.id.as_str()) else {
        return false;
    };
    !name.starts_with("__")
        && matches!(slots.targets.as_slice(), [ast::Expr::Name(n)] if n.id == "__slots__")
        && matches!(items.elts.as_slice(), [ast::Expr::StringLiteral(s)] if s.value.to_str() == name)
        && field.simple
        && field.value.is_none()
        && graph.resolve_type(module, &annotation.value)
            == Some(Binding::Intrinsic(Intrinsic::Final))
        && int(&annotation.slice)
        && init.name.as_str() == "__init__"
        && init.decorator_list.is_empty()
        && init.type_params.is_none()
        && !init.is_async
        && matches!(init.returns.as_deref(), Some(ast::Expr::NoneLiteral(_)))
        && p.kwonlyargs.is_empty()
        && p.vararg.is_none()
        && p.kwarg.is_none()
        && receiver.annotation().is_none()
        && receiver.default.is_none()
        && value.annotation().is_some_and(int)
        && value.default.as_deref().is_none_or(|d| {
            matches!(d, ast::Expr::NumberLiteral(n)
            if matches!(&n.value, ast::Number::Int(v) if v.as_i64().is_some()))
        })
        && matches!(store.targets.as_slice(), [target]
            if receiver_field(target, receiver.name().as_str()) == Some(name))
        && store
            .value
            .as_name_expr()
            .is_some_and(|n| n.id == value.name().as_str())
}

fn marker(node: &ast::StmtClassDef) -> bool {
    node.decorator_list.is_empty()
        && node.body.iter().all(|line| {
            matches!(line, ast::Stmt::Pass(_))
                || matches!(line, ast::Stmt::Expr(e)
                if matches!(&*e.value, ast::Expr::StringLiteral(_) | ast::Expr::EllipsisLiteral(_)))
        })
}

/// The native record store cannot call a descriptor inherited from a builtin base.
pub(super) fn inherited_descriptor(name: &str, mro: &[u32]) -> bool {
    let inherits =
        |base| crate::frontend::exception_kind(base).is_some_and(|kind| mro.contains(&kind));
    match name {
        "args"
        | "__cause__"
        | "__context__"
        | "__traceback__"
        | "__suppress_context__"
        | "__dict__"
        | "__class__"
        | "__weakref__" => true,
        "value" => inherits("StopIteration"),
        "name" => inherits("NameError") || inherits("AttributeError") || inherits("ImportError"),
        "obj" => inherits("AttributeError"),
        "errno" | "strerror" | "filename" | "filename2" | "characters_written" => {
            inherits("OSError")
        }
        "msg" | "path" | "name_from" => inherits("ImportError"),
        "encoding" | "object" | "start" | "end" | "reason" => inherits("UnicodeEncodeError"),
        _ => false,
    }
}

fn builtin_mro(kind: u32) -> Vec<u32> {
    let parent = match kind {
        0 => return vec![0],
        1 | 32 | 59 | 61 => 0,
        3 | 4 | 93 => 2, // ArithmeticError subclasses.
        6 | 7 => 5,
        17 => 8,
        18 => 17,
        20..=24 | 44 | 45 | 50 | 51 | 68 | 72 => 12,
        46..=49 => 45,
        37 => 10,
        40 => 39, // UnboundLocalError derives from NameError.
        42 => 41,
        56 => 55,      // IndentationError derives from SyntaxError.
        92 => 56,      // TabError derives from IndentationError.
        81..=91 => 80, // The builtin warning categories derive directly from Warning.
        _ => 1,
    };
    let mut out = vec![kind];
    out.extend(builtin_mro(parent));
    out
}

/// Exception inherits BaseException's initializer. A direct call passes the
/// receiver explicitly, and must resolve to the unshadowed builtin.
pub(crate) fn explicit_message_initializer<'a>(
    module: &SourceModule,
    call: &'a ast::ExprCall,
) -> Option<(&'a str, &'a str, &'a [ast::Expr])> {
    let ast::Expr::Attribute(method) = call.func.as_ref() else {
        return None;
    };
    let base = method.value.as_name_expr()?.id.as_str();
    let (receiver, values) = call.arguments.args.split_first()?;
    (method.attr.as_str() == "__init__"
        && matches!(base, "Exception" | "BaseException")
        && !module.bindings.contains_key(base)
        && call.arguments.keywords.is_empty())
    .then_some((base, receiver.as_name_expr()?.id.as_str(), values))
}

/// A branch may compute a local without making the record layout conditional.
/// This is only a shape check. Lowering still checks and executes the test,
/// import, and expressions in their original positions when the body is live.
pub(super) fn local_choice(init: &ast::StmtFunctionDef, branch: &ast::StmtIf) -> bool {
    let mut params = init.parameters.iter_non_variadic_params();
    let Some(receiver) = params.next() else {
        return false;
    };
    let local =
        |s: &str| s != receiver.name().as_str() && !matches!(s, "super" | "__class__" | "__init__");
    let parameter = |s: &str| {
        local(s)
            && init
                .parameters
                .iter_non_variadic_params()
                .skip(1)
                .any(|p| p.name().as_str() == s)
    };
    let assignment = |stmt: &ast::Stmt| {
        let ast::Stmt::Assign(a) = stmt else {
            return None;
        };
        let [ast::Expr::Name(name)] = a.targets.as_slice() else {
            return None;
        };
        // No receiver references, nested stores, explicit initialization or
        // escapes through a closure. Only simple values and calls are needed.
        if !local(name.id.as_str())
            || ast::helpers::any_over_expr(&a.value, |e| match e {
                ast::Expr::Name(n) => {
                    !local(n.id.as_str())
                        || matches!(n.id.as_str(), "locals" | "vars" | "eval" | "exec")
                }
                ast::Expr::Attribute(attr) => attr.attr.as_str() != "format",
                ast::Expr::StringLiteral(_) | ast::Expr::NoneLiteral(_) | ast::Expr::Call(_) => {
                    false
                }
                _ => true,
            })
        {
            return None;
        }
        Some(name.id.clone())
    };

    match (branch.test.as_ref(), branch.elif_else_clauses.as_slice()) {
        // A missing optional argument gets a value on the None path.
        (ast::Expr::Compare(test), []) => {
            let [ast::Expr::Name(arg), ast::Expr::NoneLiteral(_)] = test.operands.as_ref() else {
                return false;
            };
            matches!(test.ops.as_ref(), [ast::CmpOp::Is])
                && parameter(arg.id.as_str())
                && matches!(branch.body.as_slice(), [stmt] if assignment(stmt).as_ref() == Some(&arg.id))
        }
        // Both arms write the same local. A branch-local import may supply
        // the function used to compute it, never an alias of the receiver.
        (ast::Expr::Name(arg), [other]) if other.test.is_none() && parameter(arg.id.as_str()) => {
            let [no] = other.body.as_slice() else {
                return false;
            };
            let Some(dest) = assignment(no) else {
                return false;
            };
            if parameter(dest.as_str()) {
                return false;
            }
            let yes = match branch.body.as_slice() {
                [stmt] => stmt,
                [ast::Stmt::ImportFrom(i), stmt] if i.level == 0 && !i.is_lazy => {
                    let [binding] = i.names.as_slice() else {
                        return false;
                    };
                    let name = binding.name.as_str();
                    if i.module.is_none()
                        || binding.asname.is_some()
                        || !local(name)
                        || parameter(name)
                        || name == dest.as_str()
                        || !matches!(stmt, ast::Stmt::Assign(a)
                            if matches!(a.value.as_ref(), ast::Expr::Call(c)
                                if c.func.as_name_expr().is_some_and(|n| n.id == name)))
                    {
                        return false;
                    }
                    stmt
                }
                _ => return false,
            };
            assignment(yes) == Some(dest)
        }
        _ => false,
    }
}

/// A literal None on a nullable exception field also lives on its class.
/// The constructor must still initialize the instance unconditionally.
/// The normal annotation and scalar checks validate the complete union.
pub(super) fn optional_default(field: &ast::StmtAnnAssign) -> bool {
    field.simple
        && field
            .value
            .as_deref()
            .is_some_and(ast::Expr::is_none_literal_expr)
        && matches!(field.annotation.as_ref(), ast::Expr::BinOp(union)
            if union.op == ast::Operator::BitOr
                && (union.left.is_none_literal_expr() || union.right.is_none_literal_expr()))
}

/// A fixed exception record stores the arguments supplied by one unconditional base initializer.
fn fixed_layout(module: &SourceModule, init: &ast::StmtFunctionDef) -> bool {
    if !init.body.iter().all(|stmt| match stmt {
        ast::Stmt::Expr(_) | ast::Stmt::Assign(_) | ast::Stmt::Pass(_) => true,
        ast::Stmt::AnnAssign(field) => field.value.is_some(),
        ast::Stmt::If(branch) => init.name.as_str() == "__init__" && local_choice(init, branch),
        _ => false,
    }) {
        return false;
    }
    let Some(first) = init.parameters.iter_non_variadic_params().next() else {
        return false;
    };
    init.body
        .iter()
        .filter(|stmt| {
            matches!(stmt, ast::Stmt::Expr(expr) if matches!(&*expr.value, ast::Expr::Call(call)
                if super_init(call) || init.name.as_str() == "__init__"
                    && explicit_message_initializer(module, call)
                        .is_some_and(|(_, receiver, _)| receiver == first.name().as_str())))
        })
        .count()
        == 1
}

/// C3 merge rejects inconsistent or repeated bases before any descriptor is emitted.
fn linearize(direct: &[u32], mut paths: Vec<Vec<u32>>) -> Option<Vec<u32>> {
    if direct.iter().collect::<HashSet<_>>().len() != direct.len() {
        return None;
    }
    paths.push(direct.to_vec());
    let mut out = Vec::new();
    while paths.iter().any(|p| !p.is_empty()) {
        let id = paths.iter().filter_map(|p| p.first()).find(|id| {
            paths
                .iter()
                .all(|p| !p.get(1..).unwrap_or_default().contains(id))
        })?;
        let id = *id;
        out.push(id);
        for path in &mut paths {
            if path.first() == Some(&id) {
                path.remove(0);
            }
        }
    }
    Some(out)
}

pub(super) struct Declarations {
    pub ids: HashMap<DefinitionId, u32>,
    pub named: Vec<NamedException>,
    pub layouts: HashSet<DefinitionId>,
    /// Proved on the original AST before stripping the builtin base from the record.
    pub positional_payloads: HashSet<DefinitionId>,
    /// A concrete descendant shares one compatible record prefix with its parent.
    pub storage_parent: HashMap<DefinitionId, DefinitionId>,
}
pub(super) fn collect(graph: &SourceGraph) -> Result<Declarations, String> {
    let mut ids: HashMap<DefinitionId, u32> = HashMap::new();
    let mut named: Vec<NamedException> = Vec::new();
    let mut layouts = HashSet::new();
    let mut positional_payloads = HashSet::new();
    let mut storage_parent = HashMap::new();
    let mut implementation = HashMap::<DefinitionId, DefinitionId>::new();
    loop {
        let before = ids.len();
        for (module_id, module) in graph.modules.iter().enumerate() {
            for (statement, syntax) in module.parsed.syntax().body.iter().enumerate() {
                let ast::Stmt::ClassDef(node) = syntax else {
                    continue;
                };
                let def = DefinitionId {
                    module: module_id,
                    statement,
                };
                if !graph.includes(def) || ids.contains_key(&def) {
                    continue;
                }
                let Some(arguments) = &node.arguments else {
                    continue;
                };
                if arguments.args.is_empty() {
                    continue;
                }
                let mut bases = Vec::new();
                let mut mros = Vec::new();
                let mut storage = None;
                for base in &arguments.args {
                    let (id, mro) = match graph.resolve(module_id, base) {
                        None => {
                            let Some(id) = base
                                .as_name_expr()
                                .and_then(|n| crate::frontend::exception_kind(n.id.as_str()))
                            else {
                                break;
                            };
                            if matches!(id, 18 | 25..=32 | 34) {
                                return Err(module.error(base, "unsupported exception base"));
                            }
                            (id, builtin_mro(id))
                        }
                        Some(Binding::Definition(parent)) => {
                            let Some(&id) = ids.get(&parent) else {
                                break;
                            };
                            if layouts.contains(&parent) {
                                match storage {
                                    None => storage = Some(parent),
                                    // Two pass-only branches can share exactly the same layout and methods.
                                    Some(earlier) if implementation[&earlier] == implementation[&parent] => {}
                                    Some(earlier) if named[(ids[&earlier] - FIRST_USER_EXCEPTION) as usize]
                                        .ancestors.contains(&id) => {}
                                    Some(earlier) if named[(id - FIRST_USER_EXCEPTION) as usize]
                                        .ancestors.contains(&ids[&earlier]) => storage = Some(parent),
                                    Some(_) => return Err(module.error(base, "multiple independent exception payload layouts are unsupported")),
                                }
                            }
                            (
                                id,
                                named[(id - FIRST_USER_EXCEPTION) as usize]
                                    .ancestors
                                    .clone(),
                            )
                        }
                        _ => break,
                    };
                    bases.push(id);
                    mros.push(mro);
                }
                if bases.len() != arguments.args.len() {
                    continue;
                }
                if !arguments.keywords.is_empty() || node.type_params.is_some() {
                    return Err(module.error(
                        node,
                        "exception metaclasses and type parameters are unsupported",
                    ));
                }
                let mro = linearize(&bases, mros).ok_or_else(|| {
                    module.error(node, "inconsistent exception method resolution order")
                })?;
                let base = *mro
                    .iter()
                    .find(|&&kind| kind < FIRST_USER_EXCEPTION)
                    .unwrap();
                let id = FIRST_USER_EXCEPTION + named.len() as u32;
                let mut ancestors = vec![id];
                ancestors.extend(mro);
                if !marker(node) {
                    if matches!(base, 41 | 42) {
                        return Err(module.error(
                            node,
                            "custom import exception payload layouts are unsupported",
                        ));
                    }
                    let method = |name: &str| {
                        node.body
                            .iter()
                            .filter_map(ast::Stmt::as_function_def_stmt)
                            .find(|f| f.name.as_str() == name)
                    };
                    let initializer = method("__init__").or_else(|| method("__post_init__"));
                    if positional_payload(graph, def, node) {
                        positional_payloads.insert(def);
                    } else if (storage.is_none() || initializer.is_some())
                        && !initializer.is_some_and(|init| fixed_layout(module, init))
                    {
                        return Err(module.error(
                            node,
                            "use a pass-only body or a fixed initializer with one call to super().__init__()",
                        ));
                    }
                    layouts.insert(def);
                    implementation.insert(def, def);
                }
                if let Some(parent) = storage {
                    storage_parent.insert(def, parent);
                    layouts.insert(def);
                    let origin = implementation[&parent];
                    implementation.entry(def).or_insert(origin);
                }
                ids.insert(def, id);
                named.push(NamedException {
                    id,
                    name: if module_id == graph.entry {
                        node.name.to_string()
                    } else {
                        // The bundled unittest shim re-exports CPython's unittest.case.SkipTest.
                        let module =
                            if module.is_bundled("unittest") && node.name.as_str() == "SkipTest" {
                                "unittest.case"
                            } else {
                                &module.name
                            };
                        format!("{module}.{}", node.name)
                    },
                    base,
                    ancestors,
                });
            }
        }
        if ids.len() == before {
            break;
        }
    }
    Ok(Declarations {
        ids,
        named,
        layouts,
        positional_payloads,
        storage_parent,
    })
}

/// Reserve the base exception arguments in the common prefix of every concrete descendant.
pub(super) fn install_argument_slot(c: &mut Class, module: &SourceModule) {
    // This ABI slot is not a Python identifier, constructor parameter,
    // dataclass comparison field, or repr field. The frontend gives
    // the tuple slot its native exception field type during layout.
    let tuple_args = c.positional_payload || c.forwarder.is_some() || c.methods.iter().filter(|m| matches!(m.name.as_str(), "__init__" | "__post_init__"))
                .flat_map(|m| &m.body).any(|stmt| matches!(stmt, ast::Stmt::Expr(e)
                    if matches!(&*e.value, ast::Expr::Call(call) if explicit_message_initializer(module, call).is_some()
                        || super_init(call) && call.arguments.args.len() != 1)));
    let annotation = ruff_python_parser::parse_expression("str | None")
        .expect("static annotation")
        .expr()
        .clone();
    c.fields.push(Field {
        module: c.definition.module,
        name: if tuple_args {
            EXCEPTION_ARGS_SLOT
        } else {
            "<exception message>"
        }
        .into(),
        ty: annotation.into(),
        default: None,
        weak_proxy: false,
        kw_only: false,
        repr: false,
        compare: false,
    });
}
