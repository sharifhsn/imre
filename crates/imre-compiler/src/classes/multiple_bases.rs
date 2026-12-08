//! Several bases that each bring instance fields or methods.
//!
//! The first base stays the storage base: its layout is a prefix of the subclass
//! layout, so a subclass instance can be viewed through it. The fields of every
//! further base follow the class's own fields. Such a base is an ancestor for
//! method lookup and type tests, but an instance is never viewed through it:
//! its methods are compiled again for the subclass layout, as every inherited
//! method is, and its initializer is kept under a private name for the same reason.

use super::*;
use ruff_python_ast::comparable::ComparableExpr;

const BASE_INITIALIZER: &str = "<init ";

/// The private method name for the initializer of a further storage base.
pub(crate) fn base_initializer(base: DefinitionId) -> String {
    format!("{BASE_INITIALIZER}{}:{}>", base.module, base.statement)
}

pub(crate) fn is_base_initializer(name: &str) -> bool {
    name.starts_with(BASE_INITIALIZER)
}

const SUPER_COPY: &str = "<super ";

/// The private name under which a class keeps the method that a `super()` call
/// reaches in `owner` when its own entry for `name` is another method.
pub(crate) fn super_copy(owner: DefinitionId, name: &str) -> String {
    if name == "__init__" {
        return base_initializer(owner);
    }
    format!("{SUPER_COPY}{}:{}> {name}", owner.module, owner.statement)
}

fn is_private_copy(name: &str) -> bool {
    name.starts_with(BASE_INITIALIZER) || name.starts_with(SUPER_COPY)
}

/// How a class calls a method of one of its bases on its own instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BaseMethod {
    /// The class's own entry for the name is that method.
    Entry,
    /// The method compiled for the base, through a view of the instance.
    View,
    /// A copy compiled for the class under a private name.
    Copy,
}

/// Whether `class` can run the methods compiled for its base at `position` in
/// its order: the instance starts with that base's layout and the order
/// continues as the base's own, so each `super()` call inside finds the same method.
pub(crate) fn runs_as_base<'a, 'syntax: 'a>(
    class: &Class<'syntax>,
    lookup: &impl Fn(usize) -> &'a Class<'syntax>,
    position: usize,
) -> bool {
    let id = class.bases[position];
    let base = lookup(id);
    let viewed = base.fields.is_empty()
        || std::iter::successors(class.storage_base, |&id| lookup(id).storage_base)
            .any(|lineage| lineage == id);
    viewed && class.bases[position + 1..] == base.bases[..]
}

/// The base after `owner` in the order of `class` that declares `name`, and how
/// the class calls it. `owner` is the class whose body holds the `super()` call.
pub(crate) fn super_target<'a, 'syntax: 'a>(
    class: &Class<'syntax>,
    lookup: &impl Fn(usize) -> &'a Class<'syntax>,
    owner: DefinitionId,
    name: &str,
) -> Option<(usize, BaseMethod)> {
    let start = if owner == class.definition {
        0
    } else {
        class
            .bases
            .iter()
            .position(|&id| lookup(id).definition == owner)?
            + 1
    };
    let position = start
        + class.bases[start..]
            .iter()
            .position(|&id| declares(lookup(id), name))?;
    let target = lookup(class.bases[position]);
    let entry = name != "__init__"
        && class
            .methods
            .iter()
            .zip(&class.method_kinds)
            .zip(&class.method_origins)
            .any(|((method, kind), origin)| {
                method.name.as_str() == name
                    && *kind == MethodKind::Instance
                    && *origin == target.definition
            });
    let method = if entry {
        BaseMethod::Entry
    } else if runs_as_base(class, lookup, position) {
        BaseMethod::View
    } else {
        BaseMethod::Copy
    };
    Some((class.bases[position], method))
}

/// Give a class with several bases a copy of every method that a `super()` call
/// in one of its methods reaches and that neither its own entry nor the method
/// compiled for the base provides.
pub(super) fn bind_super_calls<'syntax>(
    class: &mut Class<'syntax>,
    classes: &[Option<Class<'syntax>>],
) {
    let lookup = |id: usize| classes[id].as_ref().expect("bases are collected first");
    let mut pending: Vec<usize> = (0..class.methods.len()).collect();
    while let Some(index) = pending.pop() {
        let owner = class.method_origins[index];
        for name in super_calls(&class.methods[index].function) {
            let Some((id, BaseMethod::Copy)) = super_target(class, &lookup, owner, &name) else {
                continue;
            };
            let target = lookup(id);
            let copy = super_copy(target.definition, &name);
            if class
                .methods
                .iter()
                .any(|method| method.name.as_str() == copy)
            {
                continue;
            }
            let source = if name == "__init__" {
                target.initializer
            } else {
                (0..target.methods.len()).find(|&index| {
                    target.methods[index].name.as_str() == name
                        && target.method_kinds[index] == MethodKind::Instance
                })
            };
            let Some(source) =
                source.filter(|&index| target.method_origins[index] == target.definition)
            else {
                continue;
            };
            let function = target.methods[source].function.clone();
            let range = function.name.range;
            class.methods.push(ClassMethod {
                name: ast::Identifier::new(copy, range),
                function,
            });
            class.method_kinds.push(MethodKind::Instance);
            class.method_origins.push(target.definition);
            pending.push(class.methods.len() - 1);
        }
    }
}

/// How an initializer passes construction on with `super().__init__()`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chaining {
    /// It never calls `super().__init__()`.
    Ends,
    /// It calls `super().__init__()` once, as a statement of its own that always runs.
    Continues,
    Irregular,
}

fn chaining(init: &ast::StmtFunctionDef) -> Chaining {
    struct Returns(bool);
    impl<'a> Visitor<'a> for Returns {
        fn visit_stmt(&mut self, statement: &'a ast::Stmt) {
            self.0 |= statement.is_return_stmt();
            ruff_python_ast::visitor::walk_stmt(self, statement);
        }
    }
    let calls = super_calls(init)
        .iter()
        .filter(|name| name.as_str() == "__init__")
        .count();
    if calls == 0 {
        return Chaining::Ends;
    }
    let statements = init
        .body
        .iter()
        .filter(|statement| call_statement(statement).is_some_and(super_init))
        .count();
    let mut returns = Returns(false);
    returns.visit_body(&init.body);
    if calls == 1 && statements == 1 && !returns.0 {
        Chaining::Continues
    } else {
        Chaining::Irregular
    }
}

/// One `__init__` in a class's order.
struct Link {
    definition: DefinitionId,
    /// The base that declares it; the class itself otherwise.
    base: Option<usize>,
    chaining: Chaining,
}

/// Explicit `Base.__init__(self, ...)` statements for further storage bases,
/// removed while the ordinary single-lineage initializer rules run.
pub(super) struct BaseCalls {
    /// Statement positions in the initializer, ascending, with the base each one starts.
    calls: Vec<(usize, usize)>,
    padded: bool,
}

fn initializer(node: &ast::StmtClassDef) -> Option<(usize, &ast::StmtFunctionDef)> {
    node.body
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, statement)| match statement {
            ast::Stmt::FunctionDef(method) if method.name.as_str() == "__init__" => {
                Some((index, method))
            }
            _ => None,
        })
}

fn call_statement(statement: &ast::Stmt) -> Option<&ast::ExprCall> {
    let ast::Stmt::Expr(statement) = statement else {
        return None;
    };
    statement.value.as_call_expr()
}

/// Hide the initializer calls of the further storage bases from the class statement.
pub(super) fn without_base_calls<'syntax>(
    graph: &SourceGraph,
    definition: DefinitionId,
    node: &ast::StmtClassDef,
    extras: &[(usize, DefinitionId)],
) -> Option<(Cow<'syntax, ast::StmtClassDef>, BaseCalls)> {
    let (method, init) = initializer(node)?;
    let calls: Vec<(usize, usize)> = init
        .body
        .iter()
        .enumerate()
        .filter_map(|(index, statement)| {
            let call = call_statement(statement)?;
            let &(base, _) = extras
                .iter()
                .find(|&&(_, base)| direct_base_init(graph, definition.module, base, init, call))?;
            Some((index, base))
        })
        .collect();
    if calls.is_empty() {
        return None;
    }
    let mut hidden = node.clone();
    let ast::Stmt::FunctionDef(copy) = &mut hidden.body[method] else {
        unreachable!("the initializer is a function definition")
    };
    for &(index, _) in calls.iter().rev() {
        copy.body.remove(index);
    }
    let padded = copy.body.is_empty();
    if padded {
        copy.body.push(ast::Stmt::Pass(ast::StmtPass {
            range: init.range,
            node_index: ast::AtomicNodeIndex::NONE,
        }));
    }
    Some((Cow::Owned(hidden), BaseCalls { calls, padded }))
}

/// Python's C3 linearization of the listed bases, each followed by its own order.
fn linearize(listed: &[usize], lineage: impl Fn(usize) -> Vec<usize>) -> Option<Vec<usize>> {
    let mut sequences: Vec<Vec<usize>> = listed
        .iter()
        .map(|&base| {
            let mut sequence = vec![base];
            sequence.extend(lineage(base));
            sequence
        })
        .collect();
    sequences.push(listed.to_vec());
    let mut order = Vec::new();
    loop {
        sequences.retain(|sequence| !sequence.is_empty());
        if sequences.is_empty() {
            return Some(order);
        }
        let head = sequences.iter().map(|sequence| sequence[0]).find(|head| {
            sequences
                .iter()
                .all(|sequence| !sequence[1..].contains(head))
        })?;
        order.push(head);
        for sequence in &mut sequences {
            if sequence[0] == head {
                sequence.remove(0);
            }
        }
    }
}

/// Whether the class statement itself defines the method. A class without fields
/// receives a synthesized `__init__` that Python does not see.
fn declares(class: &Class, name: &str) -> bool {
    if name == "__init__" {
        return initializer(class.node.as_ref()).is_some();
    }
    class
        .methods
        .iter()
        .zip(&class.method_origins)
        .any(|(method, origin)| method.name.as_str() == name && *origin == class.definition)
}

/// The first class in `order` that declares `name` itself.
fn declaring_class(order: &[usize], classes: &[Option<Class>], name: &str) -> Option<DefinitionId> {
    order.iter().find_map(|&id| {
        let class = classes[id].as_ref()?;
        declares(class, name).then_some(class.definition)
    })
}

/// The class whose `__init__` runs when `class` is constructed or initialized.
fn initializer_owner(class: &Class, classes: &[Option<Class>]) -> Option<DefinitionId> {
    if declares(class, "__init__") {
        return Some(class.definition);
    }
    let origin = class.method_origins[class.initializer?];
    class
        .bases
        .iter()
        .filter_map(|&id| classes[id].as_ref())
        .any(|ancestor| ancestor.definition == origin && declares(ancestor, "__init__"))
        .then_some(origin)
}

/// The class whose method a `super().name()` call reaches when it is resolved
/// from the calling method's own class, as single-lineage lowering does.
fn lexical_super(class: &Class, classes: &[Option<Class>], name: &str) -> Option<DefinitionId> {
    let origin = |id: usize| {
        let parent = classes[id].as_ref()?;
        if name == "__init__" {
            return initializer_owner(parent, classes);
        }
        parent
            .methods
            .iter()
            .position(|method| method.name.as_str() == name)
            .map(|index| parent.method_origins[index])
    };
    if name == "__init__" {
        return class.storage_base.and_then(origin);
    }
    class
        .bases
        .first()
        .and_then(|&first| origin(first))
        .or_else(|| class.storage_base.and_then(origin))
}

/// Every `super().name(...)` call in a method body.
fn super_calls(method: &ast::StmtFunctionDef) -> Vec<String> {
    struct Calls(Vec<String>);
    impl<'a> Visitor<'a> for Calls {
        fn visit_expr(&mut self, expression: &'a ast::Expr) {
            if let ast::Expr::Call(call) = expression
                && let Some((method, _)) = super_method(call)
            {
                self.0.push(method.attr.to_string());
            }
            walk_expr(self, expression);
        }
    }
    let mut calls = Calls(Vec::new());
    calls.visit_body(&method.body);
    calls.0
}

/// Complete a class collected along its first base with the fields, methods and
/// lookup order its further bases contribute.
pub(super) fn extend<'syntax>(
    graph: &SourceGraph,
    class: &mut Class<'syntax>,
    source: &Cow<'syntax, ast::StmtClassDef>,
    listed: &[usize],
    extras: &[usize],
    classes: &[Option<Class<'syntax>>],
    hidden: Option<BaseCalls>,
) -> Result<(), Diagnostic> {
    let module = &graph.modules[class.definition.module];
    let node = source.as_ref();
    let base = |id: usize| classes[id].as_ref().expect("bases are collected first");
    if class.dataclass.is_some()
        || class.enum_members.is_some()
        || class.mapping
        || class.forwarder.is_some()
    {
        return Err(module.diagnostic(
            node,
            "this kind of class cannot combine several independent bases",
        ));
    }
    for &extra in extras {
        let extra = base(extra);
        if extra.dataclass.is_some()
            || extra.enum_members.is_some()
            || extra.mapping
            || extra.forwarder.is_some()
            || extra.abc
            || !extra.abstract_methods.is_empty()
            || extra.static_bindings.contains_key("__slots__")
        {
            return Err(module.diagnostic(
                node,
                &format!(
                    "{} cannot be a further base: only ordinary classes are combined",
                    extra.name
                ),
            ));
        }
    }
    let order = linearize(listed, |id| base(id).bases.clone()).ok_or_else(|| {
        module.diagnostic(node, "the bases have no consistent method resolution order")
    })?;
    let storage: Vec<usize> = extras
        .iter()
        .copied()
        .filter(|&extra| !base(extra).fields.is_empty())
        .collect();

    // Restore the initializer calls and require one for each further storage base.
    let original = initializer(node);
    if let Some(hidden) = &hidden {
        let (_, original) = original.expect("hidden calls come from an initializer");
        let index = class
            .initializer
            .filter(|&index| class.method_origins[index] == class.definition)
            .expect("an explicit initializer stays the class initializer");
        let method = class.methods[index].function.make_mut();
        if hidden.padded {
            method.body.clear();
        }
        for &(position, _) in &hidden.calls {
            if position > method.body.len() {
                return Err(module.diagnostic(original, "unsupported initializer rewrite"));
            }
            method
                .body
                .insert(position, original.body[position].clone());
        }
        if method.body.len() != original.body.len() {
            return Err(module.diagnostic(original, "unsupported initializer rewrite"));
        }
    }
    // Every `__init__` in the order, the class's own first.
    let explicit = class
        .initializer
        .is_some_and(|index| class.method_origins[index] == class.definition)
        && !class.generated_initializer;
    let own = original.filter(|_| explicit).map(|(_, init)| init);
    let mut chain = Vec::new();
    if let Some(init) = own {
        chain.push(Link {
            definition: class.definition,
            base: None,
            chaining: chaining(init),
        });
    }
    for &id in &order {
        let parent = base(id);
        if let Some((_, init)) = initializer(parent.node.as_ref()) {
            chain.push(Link {
                definition: parent.definition,
                base: Some(id),
                chaining: chaining(init),
            });
        }
    }
    let link_name = |link: &Link| {
        link.base
            .map_or(class.name.as_str(), |id| base(id).name.as_str())
    };
    let link_of = |id: usize| {
        let owner = initializer_owner(base(id), classes)?;
        chain.iter().position(|link| link.definition == owner)
    };

    // Each initializer was checked against the class its `super().__init__()`
    // reaches on its own. Where this order continues in another class first,
    // every initializer up to that class has to pass construction on.
    let mut diverted = false;
    for (index, link) in chain.iter().enumerate() {
        if link.chaining == Chaining::Ends {
            continue;
        }
        let lexical = match link.base {
            Some(id) => lexical_super(base(id), classes, "__init__"),
            None => lexical_super(class, classes, "__init__"),
        };
        if chain.get(index + 1).map(|next| next.definition) == lexical {
            continue;
        }
        diverted = true;
        let Some(owner) = lexical else {
            continue;
        };
        let end = chain
            .iter()
            .position(|link| link.definition == owner)
            .unwrap_or(chain.len());
        if let Some(broken) = chain[index..end]
            .iter()
            .find(|link| link.chaining != Chaining::Continues)
        {
            return Err(module.diagnostic(
                node,
                &format!(
                    "super().__init__() in {} continues in another class for {}, so {}.__init__ must call super().__init__() exactly once, as a statement of its own",
                    link_name(link),
                    class.name,
                    link_name(broken)
                ),
            ));
        }
    }
    if !storage.is_empty() || diverted {
        let exposing = class
            .storage_base
            .into_iter()
            .chain(storage.iter().copied())
            .chain(chain.iter().filter_map(|link| link.base))
            .map(base)
            .find(|parent| parent.init_exposes_self);
        if let Some(parent) = exposing {
            return Err(module.diagnostic(
                node,
                &format!(
                    "{}.__init__ uses the instance before every base is initialized",
                    parent.name
                ),
            ));
        }
        let hooked = storage
            .iter()
            .copied()
            .chain(chain.iter().filter_map(|link| link.base))
            .map(base)
            .find(|parent| !parent.init_hooks.is_empty());
        if let Some(parent) = hooked {
            return Err(module.diagnostic(
                node,
                &format!(
                    "{}.__init__ calls methods that a combined class could override",
                    parent.name
                ),
            ));
        }
    }

    // The initializers that certainly run: the first in the order, those the
    // class's own `__init__` calls by name, and whatever each passes on to.
    let calls = hidden.as_ref().map_or(&[][..], |hidden| &hidden.calls);
    let mut entered = vec![false; chain.len()];
    if let Some(first) = entered.first_mut() {
        *first = true;
    }
    let first_base = class
        .storage_base
        .filter(|&first| !base(first).fields.is_empty());
    if own.is_some() {
        for &(_, id) in calls {
            if let Some(index) = link_of(id) {
                entered[index] = true;
            }
        }
        // The single-lineage rules made the class start its first base.
        if chain[0].chaining == Chaining::Ends
            && let Some(index) = first_base.and_then(link_of)
        {
            entered[index] = true;
        }
    }
    for index in 1..chain.len() {
        if entered[index - 1] && chain[index - 1].chaining == Chaining::Continues {
            entered[index] = true;
        }
    }
    let receiver = own
        .and_then(|init| init.parameters.iter_non_variadic_params().next())
        .map(|parameter| parameter.name().as_str());
    let starts = |init: &ast::StmtFunctionDef, call: &ast::ExprCall, id: usize| {
        direct_base_init(
            graph,
            class.definition.module,
            base(id).definition,
            init,
            call,
        )
    };
    // The last statement of the class's own `__init__` that starts a further base.
    let mut ready = calls.iter().map(|&(position, _)| position).max();
    for &extra in &storage {
        let parent = base(extra);
        let mut found = calls.iter().filter(|&&(_, id)| id == extra);
        let call = found.next();
        if parent.initializer.is_none() || parent.generated_initializer {
            return Err(module.diagnostic(
                node,
                &format!("{} has no explicit __init__ to call", parent.name),
            ));
        }
        let Some(init) = own else {
            if link_of(extra).is_some_and(|index| entered[index]) {
                continue;
            }
            return Err(module.diagnostic(
                node,
                "a class with several storage bases needs an __init__ that calls each base initializer",
            ));
        };
        if found.next().is_some() || !link_of(extra).is_some_and(|index| entered[index]) {
            return Err(module.diagnostic(
                init,
                &format!(
                    "__init__ must call {}.__init__(self, ...) exactly once",
                    parent.name
                ),
            ));
        }
        let Some(&(position, _)) = call else {
            // It starts through `super().__init__()` or the first base's initializer.
            let through = init.body.iter().position(|statement| {
                call_statement(statement).is_some_and(|call| {
                    if chain[0].chaining == Chaining::Continues {
                        super_init(call)
                    } else {
                        first_base.is_some_and(|first| starts(init, call, first))
                    }
                })
            });
            if chain[0].chaining != Chaining::Irregular
                && let Some(position) = through
            {
                ready = ready.max(Some(position));
            } else if !calls.iter().any(|&(_, id)| {
                link_of(id).is_some_and(|start| {
                    link_of(extra).is_some_and(|end| {
                        chain[start..end]
                            .iter()
                            .all(|link| link.chaining == Chaining::Continues)
                    })
                })
            }) {
                return Err(module.diagnostic(
                    init,
                    "base initializers must run before any other statement of __init__",
                ));
            }
            continue;
        };
        let call = call_statement(&init.body[position]).expect("recorded call");
        let uses_receiver = call
            .arguments
            .args
            .iter()
            .skip(1)
            .chain(call.arguments.keywords.iter().map(|keyword| &keyword.value))
            .any(|argument| {
                ast::helpers::any_over_expr(argument, |expression| {
                    matches!(expression, ast::Expr::Name(name) if Some(name.id.as_str()) == receiver)
                })
            });
        if uses_receiver {
            return Err(module.diagnostic(
                call,
                "the incomplete instance cannot escape during construction",
            ));
        }
    }
    // Until every further base has started, no other statement may use the instance.
    if let (Some(init), Some(ready)) = (own, ready) {
        let uses = |expression: &ast::Expr| {
            ast::helpers::any_over_expr(
                expression,
                |expression| matches!(expression, ast::Expr::Name(name) if Some(name.id.as_str()) == receiver),
            )
        };
        let late = init.body[..ready].iter().find(|statement| {
            let starts_base = call_statement(statement).is_some_and(|call| {
                super_init(call)
                    || calls.iter().any(|&(_, id)| starts(init, call, id))
                    || class
                        .storage_base
                        .is_some_and(|first| starts(init, call, first))
            });
            // A plain store into a field needs nothing the bases set up.
            let stores = match statement {
                ast::Stmt::Assign(assign) => match assign.targets.as_slice() {
                    [ast::Expr::Attribute(target)] => Some((&*target.value, &*assign.value)),
                    _ => None,
                },
                ast::Stmt::AnnAssign(assign) => match (&*assign.target, &assign.value) {
                    (ast::Expr::Attribute(target), Some(value)) => Some((&*target.value, &**value)),
                    _ => None,
                },
                _ => None,
            }
            .is_some_and(|(object, value)| {
                matches!(object, ast::Expr::Name(name) if Some(name.id.as_str()) == receiver)
                    && !uses(value)
            });
            !starts_base
                && !stores
                && ast::helpers::any_over_body(std::slice::from_ref(*statement), uses)
        });
        if late.is_some() {
            return Err(module.diagnostic(
                &init.body[ready],
                "base initializers must run before any other statement of __init__",
            ));
        }
    }

    // An inherited initializer must be the one Python finds first.
    if original.is_none() && {
        let inherited = class.initializer.map(|index| class.method_origins[index]);
        let python = declaring_class(&order, classes, "__init__");
        python.is_some() && python != inherited
    } {
        return Err(module.diagnostic(
            node,
            "the inherited __init__ would come from a further base",
        ));
    }

    // Further storage follows the class's own fields.
    for &extra in &storage {
        for field in &base(extra).fields {
            match class.fields.iter().find(|own| own.name == field.name) {
                Some(own) => {
                    if own.module != field.module
                        || ComparableExpr::from(&own.annotation)
                            != ComparableExpr::from(&field.annotation)
                    {
                        return Err(module.diagnostic(
                            node,
                            &format!(
                                "the bases declare the field {:?} with different types",
                                field.name
                            ),
                        ));
                    }
                }
                None => {
                    let name = field.name.as_str();
                    if class.static_bindings.contains_key(name)
                        || class.exception_aliases.contains_key(name)
                        || class
                            .methods
                            .iter()
                            .any(|method| method.name.as_str() == name)
                    {
                        return Err(module.diagnostic(
                            node,
                            "an instance field cannot shadow a fixed class binding",
                        ));
                    }
                    class.fields.push(field.clone());
                }
            }
        }
    }

    // Methods follow the linearized order; the first declaring class wins.
    let setter = |kind: MethodKind| kind == MethodKind::PropertySetter;
    let mut seen: HashSet<(String, bool)> = class
        .methods
        .iter()
        .zip(&class.method_kinds)
        .zip(&class.method_origins)
        .filter(|&(_, origin)| *origin == class.definition)
        .map(|((method, kind), _)| (method.name.to_string(), setter(*kind)))
        .collect();
    for &ancestor in &order {
        let parent = base(ancestor);
        for (index, method) in parent.methods.iter().enumerate() {
            let name = method.name.as_str();
            let kind = parent.method_kinds[index];
            let origin = parent.method_origins[index];
            if is_private_copy(name) {
                if !class.methods.iter().any(|own| own.name.as_str() == name) {
                    class.methods.push(method.clone());
                    class.method_kinds.push(kind);
                    class.method_origins.push(origin);
                }
                continue;
            }
            if origin != parent.definition
                || name == "__init__"
                || (kind == MethodKind::Class
                    && !graph.inherits_class_method(class.definition, name))
                || !seen.insert((name.to_owned(), setter(kind)))
            {
                continue;
            }
            let current =
                class
                    .methods
                    .iter()
                    .zip(&class.method_kinds)
                    .position(|(own, own_kind)| {
                        own.name.as_str() == name && setter(*own_kind) == setter(kind)
                    });
            match current {
                Some(position) if class.method_origins[position] == origin => {}
                Some(position) => {
                    class.methods[position] = method.clone();
                    class.method_kinds[position] = kind;
                    class.method_origins[position] = origin;
                }
                None => {
                    if class.fields.iter().any(|field| field.name == name)
                        || class.static_bindings.contains_key(name)
                        || class.exception_aliases.contains_key(name)
                    {
                        return Err(module.diagnostic(
                            node,
                            "a mixin method conflicts with a fixed class member",
                        ));
                    }
                    class.methods.push(method.clone());
                    class.method_kinds.push(kind);
                    class.method_origins.push(origin);
                }
            }
        }
    }
    for &extra in extras {
        for (name, value) in &base(extra).static_bindings {
            if !class.static_bindings.contains_key(name)
                && !class.fields.iter().any(|field| &field.name == name)
                && !class
                    .methods
                    .iter()
                    .any(|method| method.name.as_str() == name)
            {
                class.static_bindings.insert(name.clone(), value.clone());
            }
        }
    }
    class.bases = order;
    class.node = source.clone();
    class.combined = true;
    // A base whose compiled initializer does not fit this class starts through a
    // copy, as does each class on its own storage lineage in the same position.
    let mut copies = Vec::new();
    for start in class
        .storage_base
        .into_iter()
        .chain(storage.iter().copied())
    {
        for ancestor in std::iter::successors(Some(start), |&id| base(id).storage_base) {
            let position = class
                .bases
                .iter()
                .position(|&id| id == ancestor)
                .expect("the order holds every ancestor");
            if runs_as_base(class, &base, position) {
                break;
            }
            let parent = base(ancestor);
            if let Some(index) = parent.initializer {
                copies.push((parent, index));
            }
        }
    }
    for (parent, index) in copies {
        let name = base_initializer(parent.method_origins[index]);
        if class
            .methods
            .iter()
            .any(|method| method.name.as_str() == name)
        {
            continue;
        }
        let function = parent.methods[index].function.clone();
        let range = function.name.range;
        class.methods.push(ClassMethod {
            name: ast::Identifier::new(name, range),
            function,
        });
        class.method_kinds.push(MethodKind::Instance);
        class.method_origins.push(parent.method_origins[index]);
    }
    bind_super_calls(class, classes);

    // Unchanged methods keep their parsed source, as in a class with one base.
    if matches!(source, Cow::Borrowed(_)) {
        for statement in &node.body {
            let ast::Stmt::FunctionDef(declared) = statement else {
                continue;
            };
            for (method, origin) in class.methods.iter_mut().zip(&class.method_origins) {
                if *origin == class.definition
                    && matches!(&method.function, MethodSource::Owned(owned) if **owned == *declared)
                {
                    method.function = MethodSource::Parsed(
                        (*module.parsed).clone(),
                        AstNodeRef::new(&module.parsed, declared),
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::linearize;

    #[test]
    fn linearization_follows_python() {
        // class A; class B(A); class C(A); class D(B, C)
        let lineage = |id: usize| match id {
            1 | 2 => vec![0],
            _ => Vec::new(),
        };
        assert_eq!(linearize(&[1, 2], lineage), Some(vec![1, 2, 0]));
        // class X(A, B) with B(A) has no consistent order.
        assert_eq!(linearize(&[0, 1], lineage), None);
        assert_eq!(linearize(&[3, 4, 5], |_| Vec::new()), Some(vec![3, 4, 5]));
    }
}
