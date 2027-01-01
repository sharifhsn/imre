//! Resolve exception identities independently of ordinary class storage.
//! A user class can carry one sealed record layout and multiple marker bases.
use super::*;
use crate::types::NamedException;

pub(crate) const FIRST_USER_EXCEPTION: u32 = 256;

pub(super) fn alias(
    graph: &SourceGraph,
    module: usize,
    value: ast::Expr<'_>,
    ids: &HashMap<DefinitionId, u32>,
) -> Option<ExceptionAlias> {
    match graph.resolve(module, value) {
        Some(Binding::Definition(def)) if ids.contains_key(&def) => {
            Some(ExceptionAlias::Named(def))
        }
        None => value.as_name_expr().and_then(|n| {
            let kind = crate::frontend::exception_kind(n.id())?;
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
pub(super) fn constructor_annotation(
    graph: &SourceGraph,
    module: usize,
    ann: ast::Expr<'_>,
) -> bool {
    let ast::ExprKind::Subscript(outer) = ann.classify() else {
        return false;
    };
    let ast::ExprKind::Subscript(inner) = outer.slice().classify() else {
        return false;
    };
    graph.resolve_type(module, outer.value()) == Some(Binding::Intrinsic(Intrinsic::ClassVar))
        && inner
            .value()
            .as_name_expr()
            .is_some_and(|v| v.id() == "type")
        && graph.resolve_type(module, inner.value()).is_none()
        && inner
            .slice()
            .as_name_expr()
            .is_some_and(|v| v.id() == "Exception" || v.id() == "BaseException")
        && graph.resolve_type(module, inner.slice()).is_none()
}

/// Direct subclasses of these builtins inherit BaseException.__new__'s
/// positional tuple and have no extra payload or constructor conversion.
/// Prove that the only initializer effect is a store of the bound integer
/// parameter into the sole declared slot, independent of all three names.
fn positional_payload(
    graph: &SourceGraph,
    definition: DefinitionId,
    node: ast::StmtClassDef<'_>,
) -> bool {
    let module = definition.module;
    let Some(bases) = &node.arguments() else {
        return false;
    };
    if !matches!(bases.args().as_array(), Some([base])
        if ["RuntimeError", "ValueError", "Exception"].iter()
            .any(|name| graph.reads_builtin(module, base, name)))
        || !bases.keywords().is_empty()
        || node.type_params().is_some()
        || !node.decorator_list().is_empty()
    {
        return false;
    }
    let body = match node.body() {
        items0
            if let Some(((ast::StmtKind::Expr(doc),), rest)) = items0
                .split_first_chunk()
                .map(|([node0], tail)| ((node0.classify(),), tail))
                && doc.value().is_string_literal_expr() =>
        {
            rest
        }
        body => body,
    };
    let Some(
        [
            ast::StmtKind::Assign(slots),
            ast::StmtKind::AnnAssign(field),
            ast::StmtKind::FunctionDef(init),
        ],
    ) = body
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let ast::ExprKind::Tuple(items) = slots.value().classify() else {
        return false;
    };
    let ast::ExprKind::Subscript(annotation) = field.annotation().classify() else {
        return false;
    };
    let int = |expr: ast::Expr<'_>| {
        expr.as_name_expr().is_some_and(|n| n.id() == "int")
            && graph.resolve_type(module, expr).is_none()
    };
    let p = &init.parameters();
    let mut positional = p.iter_positionals();
    let (Some(receiver), Some(value), None) =
        (positional.next(), positional.next(), positional.next())
    else {
        return false;
    };
    let Some([ast::StmtKind::Assign(store)]) = init
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let Some(name) = field.target().as_name_expr().map(|n| n.id()) else {
        return false;
    };
    !name.starts_with("__")
        && matches!(slots.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)]) if n.id() == "__slots__")
        && matches!(items.elts().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::StringLiteral(s)]) if s.value().to_str() == name)
        && field.simple()
        && field.value().is_none()
        && graph.resolve_type(module, annotation.value())
            == Some(Binding::Intrinsic(Intrinsic::Final))
        && int(annotation.slice())
        && init.name().as_str() == "__init__"
        && init.decorator_list().is_empty()
        && init.type_params().is_none()
        && !init.is_async()
        && matches!(
            init.returns().map(|node| node.classify()),
            Some(ast::ExprKind::NoneLiteral(_))
        )
        && p.iter_keyword_only().next().is_none()
        && p.first_vararg().is_none()
        && p.last_kwarg().is_none()
        && receiver.annotation().is_none()
        && receiver.default().is_none()
        && value.annotation().is_some_and(int)
        && value.default().is_none_or(|d| {
            matches!(d.classify(), ast::ExprKind::NumberLiteral(n)
            if matches!(&n.value(), ast::Number::Int(v) if v.as_i64().is_some()))
        })
        && matches!(store.targets().as_array(), Some([target])
            if receiver_field(target, receiver.name().as_str()) == Some(name))
        && store
            .value()
            .as_name_expr()
            .is_some_and(|n| n.id() == value.name().as_str())
}

fn marker(node: ast::StmtClassDef<'_>) -> bool {
    node.decorator_list().is_empty()
        && node.body().iter().all(|line| {
            matches!(line.classify(), ast::StmtKind::Pass(_))
                || matches!(line.classify(), ast::StmtKind::Expr(e)
                if matches!(&e.value().classify(), ast::ExprKind::StringLiteral(_) | ast::ExprKind::EllipsisLiteral(_)))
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
    call: ast::ExprCall<'a>,
) -> Option<(&'a str, &'a str, ast::NodeList<'a, ast::kind::Expr>)> {
    let ast::ExprKind::Attribute(method) = call.func().classify() else {
        return None;
    };
    let base = method.value().as_name_expr()?.id();
    let (receiver, values) = call.arguments().args().split_first()?;
    (method.attr().as_str() == "__init__"
        && matches!(base, "Exception" | "BaseException")
        && !module.bindings.contains_key(base)
        && call.arguments().keywords().is_empty())
    .then_some((base, receiver.as_name_expr()?.id(), values))
}

/// A branch may compute a local without making the record layout conditional.
/// This is only a shape check. Lowering still checks and executes the test,
/// import, and expressions in their original positions when the body is live.
pub(super) fn local_choice<'a>(init: ast::StmtFunctionDef<'_>, branch: ast::StmtIf<'a>) -> bool {
    let mut params = init.parameters().iter_non_variadic();
    let Some(receiver) = params.next() else {
        return false;
    };
    let local =
        |s: &str| s != receiver.name().as_str() && !matches!(s, "super" | "__class__" | "__init__");
    let parameter = |s: &str| {
        local(s)
            && init
                .parameters()
                .iter_non_variadic()
                .skip(1)
                .any(|p| p.name().as_str() == s)
    };
    let assignment = |stmt: ast::Stmt<'a>| {
        let ast::StmtKind::Assign(a) = stmt.classify() else {
            return None;
        };
        let Some([ast::ExprKind::Name(name)]) = a
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        // No receiver references, nested stores, explicit initialization or
        // escapes through a closure. Only simple values and calls are needed.
        if !local(name.id())
            || ast::helpers::any_over_expr(a.value(), |e| match e.classify() {
                ast::ExprKind::Name(n) => {
                    !local(n.id()) || matches!(n.id(), "locals" | "vars" | "eval" | "exec")
                }
                ast::ExprKind::Attribute(attr) => attr.attr().as_str() != "format",
                ast::ExprKind::StringLiteral(_)
                | ast::ExprKind::NoneLiteral(_)
                | ast::ExprKind::Call(_) => false,
                _ => true,
            })
        {
            return None;
        }
        Some(name.id())
    };

    match (branch.test().classify(), branch.elif_else_clauses()) {
        // A missing optional argument gets a value on the None path.
        (ast::ExprKind::Compare(test), items0) if let Some([]) = items0.as_array() => {
            let Some([ast::ExprKind::Name(arg), ast::ExprKind::NoneLiteral(_)]) = test
                .operands()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return false;
            };
            matches!(test.ops().as_array(), Some([ast::CmpOp::Is]))
                && parameter(arg.id())
                && matches!(branch.body().as_array(), Some([stmt]) if assignment(stmt).as_ref() == Some(&arg.id()))
        }
        // Both arms write the same local. A branch-local import may supply
        // the function used to compute it, never an alias of the receiver.
        (ast::ExprKind::Name(arg), items0)
            if let Some([other]) = items0.as_array()
                && other.test().is_none()
                && parameter(arg.id()) =>
        {
            let Some([no]) = other.body().as_array() else {
                return false;
            };
            let Some(dest) = assignment(no) else {
                return false;
            };
            if parameter(dest) {
                return false;
            }
            let yes = match branch.body() {
                items0 if let Some([stmt]) = items0.as_array() => stmt,
                items0
                    if let Some((ast::StmtKind::ImportFrom(i), stmt)) = items0
                        .as_array()
                        .map(|[node0, node1]| (node0.classify(), node1))
                        && i.level() == 0
                        && !i.is_lazy() =>
                {
                    let Some([binding]) = i.names().as_array() else {
                        return false;
                    };
                    let name = binding.name().as_str();
                    if i.module().is_none()
                        || binding.asname().is_some()
                        || !local(name)
                        || parameter(name)
                        || name == dest
                        || !matches!(stmt.classify(), ast::StmtKind::Assign(a)
                            if matches!(a.value().classify(), ast::ExprKind::Call(c)
                                if c.func().as_name_expr().is_some_and(|n| n.id() == name)))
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
pub(super) fn optional_default(field: ast::StmtAnnAssign<'_>) -> bool {
    field.simple()
        && field.value().is_some_and(ast::Expr::is_none_literal_expr)
        && matches!(field.annotation().classify(), ast::ExprKind::BinOp(union)
            if union.op() == ast::Operator::BitOr
                && (union.left().is_none_literal_expr() || union.right().is_none_literal_expr()))
}

/// A fixed exception record stores the arguments supplied by one unconditional base initializer.
fn fixed_layout(module: &SourceModule, init: ast::StmtFunctionDef<'_>) -> bool {
    if !init.body().iter().all(|stmt| match stmt.classify() {
        ast::StmtKind::Expr(_) | ast::StmtKind::Assign(_) | ast::StmtKind::Pass(_) => true,
        ast::StmtKind::AnnAssign(field) => field.value().is_some(),
        ast::StmtKind::If(branch) => {
            init.name().as_str() == "__init__" && local_choice(init, branch)
        }
        _ => false,
    }) {
        return false;
    }
    let Some(first) = init.parameters().iter_non_variadic().next() else {
        return false;
    };
    init.body()
        .iter()
        .filter(|stmt| {
            matches!(stmt.classify(), ast::StmtKind::Expr(expr) if matches!(&expr.value().classify(), ast::ExprKind::Call(call)
                if super_init(*call) || init.name().as_str() == "__init__"
                    && explicit_message_initializer(module, *call)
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
            for (statement, syntax) in module.parsed.syntax().body().iter().enumerate() {
                let ast::StmtKind::ClassDef(node) = syntax.classify() else {
                    continue;
                };
                let def = DefinitionId {
                    module: module_id,
                    statement,
                };
                if !graph.includes(def) || ids.contains_key(&def) {
                    continue;
                }
                let Some(arguments) = &node.arguments() else {
                    continue;
                };
                if arguments.args().is_empty() {
                    continue;
                }
                let mut bases = Vec::new();
                let mut mros = Vec::new();
                let mut storage = None;
                for base in arguments.args() {
                    let (id, mro) = match graph.resolve(module_id, base) {
                        None => {
                            let Some(id) = base
                                .as_name_expr()
                                .and_then(|n| crate::frontend::exception_kind(n.id()))
                            else {
                                break;
                            };
                            if matches!(id, 18 | 25..=32 | 34) {
                                return Err(module.error(&base, "unsupported exception base"));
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
                                    Some(_) => return Err(module.error(&base, "multiple independent exception payload layouts are unsupported")),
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
                if bases.len() != arguments.args().len() {
                    continue;
                }
                if !arguments.keywords().is_empty() || node.type_params().is_some() {
                    return Err(module.error(
                        &node,
                        "exception metaclasses and type parameters are unsupported",
                    ));
                }
                let mro = linearize(&bases, mros).ok_or_else(|| {
                    module.error(&node, "inconsistent exception method resolution order")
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
                            &node,
                            "custom import exception payload layouts are unsupported",
                        ));
                    }
                    let method = |name: &str| {
                        node.body()
                            .iter()
                            .filter_map(ast::Stmt::as_function_def_stmt)
                            .find(|f| f.name().as_str() == name)
                    };
                    let initializer = method("__init__").or_else(|| method("__post_init__"));
                    if positional_payload(graph, def, node) {
                        positional_payloads.insert(def);
                    } else if (storage.is_none() || initializer.is_some())
                        && !initializer.is_some_and(|init| fixed_layout(module, init))
                    {
                        return Err(module.error(
                            &node,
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
                        node.name().to_string()
                    } else {
                        // The bundled unittest shim re-exports CPython's unittest.case.SkipTest.
                        let module = if module.is_bundled("unittest")
                            && node.name().as_str() == "SkipTest"
                        {
                            "unittest.case"
                        } else {
                            &module.name
                        };
                        format!("{module}.{}", node.name())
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
                .flat_map(|m| m.node().body()).any(|stmt| matches!(stmt.classify(), ast::StmtKind::Expr(e)
                    if matches!(&e.value().classify(), ast::ExprKind::Call(call) if explicit_message_initializer(module, *call).is_some()
                        || super_init(*call) && call.arguments().args().len() != 1)));
    let parsed = ruff_python_parser::parse_expression("str | None").expect("static annotation");
    let annotation = parsed.expr();
    c.fields.push(Field {
        module: c.definition.module,
        name: if tuple_args {
            EXCEPTION_ARGS_SLOT
        } else {
            "<exception message>"
        }
        .into(),
        ty: FieldType::Annotation(Expression::copy(annotation)),
        default: None,
        weak_proxy: false,
        kw_only: false,
        repr: false,
        compare: false,
    });
}
