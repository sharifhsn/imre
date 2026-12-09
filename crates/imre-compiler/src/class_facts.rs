//! Class facts taken from ty's public surface.
//!
//! Every ty class query lives here, so a public ty class-facts API can replace
//! this module. A fact the public surface cannot answer is `None`; it is never
//! filled in from Imre's own class model.
//!
//! The pinned ty exposes only direct bases, so the lookup order is the C3
//! linearization of those. Member names come from ty's semantic index.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ruff_db::files::File;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_text_size::{Ranged, TextRange};
use ty_python_core::scope::NodeWithScopeRef;
use ty_python_core::{attribute_scopes, semantic_index};
use ty_python_semantic::types::ide_support::{
    static_member_type_for_attribute, type_hierarchy_supertypes,
};
use ty_python_semantic::{HasType, SemanticModel};

use crate::analysis::Session;
use crate::classes::{Classes, MethodKind};
use crate::modules::{DefinitionId, SourceGraph};

/// A class statement, identified by where its name is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClassKey {
    file: File,
    range: TextRange,
    pub(crate) name: String,
    /// The class comes from typeshed, not from compiled source.
    pub(crate) stub: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemberKind {
    InstanceAttribute,
    ClassAttribute,
    Method,
    Property,
    ClassMethod,
    StaticMethod,
}

#[derive(Clone, Debug)]
pub(crate) struct Member {
    /// `None` when a decorator cannot be identified.
    pub(crate) kind: Option<MemberKind>,
    pub(crate) owner: ClassKey,
    /// Some class in the lookup order stores this name on instances.
    pub(crate) instance: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Kinds {
    pub(crate) protocol: bool,
    pub(crate) typed_dict: bool,
    pub(crate) named_tuple: bool,
    pub(crate) enumeration: bool,
    pub(crate) dataclass: bool,
    pub(crate) abstract_class: bool,
}

#[derive(Debug)]
pub(crate) struct ClassFacts {
    /// Ancestors in lookup order, without the class itself or `object`.
    /// `None` when a base is not a class ty can name.
    pub(crate) ancestors: Option<Vec<ClassKey>>,
    /// The winning definition of every name along the lookup order.
    pub(crate) members: BTreeMap<String, Member>,
    /// ty's type of each attribute an instance method stores, as displayed.
    pub(crate) types: BTreeMap<String, String>,
    /// Instance attributes in declaration order, base classes first.
    pub(crate) field_order: Vec<String>,
    pub(crate) kinds: Kinds,
}

/// The name a definition has, and the module file that declares it.
struct Target {
    name: String,
    path: String,
}

impl Target {
    fn is(&self, module: &str, name: &str) -> bool {
        self.name == name && self.path.ends_with(&format!("{module}.pyi"))
    }

    fn typing(&self, name: &str) -> bool {
        self.is("typing", name) || self.is("typing_extensions", name)
    }
}

/// One class's own declarations.
struct Local {
    bases: Option<Vec<ClassKey>>,
    names: Vec<(String, Option<MemberKind>, bool)>,
    abstract_names: HashSet<String>,
    types: Vec<(String, String)>,
    kinds: Kinds,
}

struct Reader<'a> {
    session: &'a Session,
}

impl<'a> Reader<'a> {
    fn model(&self, file: File) -> SemanticModel<'a> {
        self.session.class_model(file)
    }

    fn target(&self, model: &SemanticModel<'a>, expression: &ast::Expr) -> Option<Target> {
        let db = model.db();
        let definition = expression
            .inferred_type(model)?
            .definition(db, &model.program_environment())?;
        let range = definition.focus_range(db)?;
        let source = ruff_db::source::source_text(db, range.file());
        Some(Target {
            name: source.as_str()[range.range()].to_owned(),
            path: range.file().path(db).as_str().to_owned(),
        })
    }

    /// Runs `read` on the class statement whose name sits at `range` in `file`.
    fn with_class<T>(
        &self,
        file: File,
        range: TextRange,
        read: impl FnOnce(&SemanticModel<'a>, &ast::StmtClassDef) -> T,
    ) -> Option<T> {
        struct Find<'n> {
            range: TextRange,
            found: Option<&'n ast::StmtClassDef>,
        }
        impl<'n> Visitor<'n> for Find<'n> {
            fn visit_stmt(&mut self, statement: &'n ast::Stmt) {
                match statement.as_class_def_stmt() {
                    Some(class) if class.name.range() == self.range => self.found = Some(class),
                    _ if self.found.is_none() => walk_stmt(self, statement),
                    _ => {}
                }
            }
        }
        let model = self.model(file);
        let parsed =
            ruff_db::parsed::parsed_module(model.db(), model.python_file()).load(model.db());
        let mut find = Find { range, found: None };
        find.visit_body(&parsed.syntax().body);
        Some(read(&model, find.found?))
    }

    fn local(&self, key: &ClassKey) -> Option<Local> {
        self.with_class(key.file, key.range, |model, class| self.read(model, class))
    }

    fn read(&self, model: &SemanticModel<'a>, class: &ast::StmtClassDef) -> Local {
        let db = model.db();
        let env = model.program_environment();
        let mut kinds = Kinds::default();
        let mut named = true;
        let mut class_bases = 0;
        for base in class.bases() {
            let base = base
                .as_subscript_expr()
                .map_or(base, |subscript| &*subscript.value);
            match self.target(model, base) {
                Some(target) if target.typing("Protocol") => kinds.protocol = true,
                Some(target) if target.typing("TypedDict") => kinds.typed_dict = true,
                Some(target) if target.typing("NamedTuple") => kinds.named_tuple = true,
                Some(target) if target.typing("Generic") || target.is("builtins", "object") => {}
                Some(_) => class_bases += 1,
                None => named = false,
            }
        }
        for decorator in &class.decorator_list {
            let expression = &decorator.expression;
            let expression = expression
                .as_call_expr()
                .map_or(expression, |call| &*call.func);
            if self
                .target(model, expression)
                .is_some_and(|target| target.is("dataclasses", "dataclass"))
            {
                kinds.dataclass = true;
            }
        }

        let bases = class.inferred_type(model).map(|ty| {
            type_hierarchy_supertypes(db, &env, ty)
                .into_iter()
                .filter_map(|base| {
                    let file = base.file.file(db);
                    let path = file.path(db).as_str();
                    let stub = path.ends_with(".pyi");
                    let key = ClassKey {
                        file,
                        range: base.selection_range,
                        name: base.name.to_string(),
                        stub,
                    };
                    let implicit = stub
                        && (path.ends_with("builtins.pyi") && key.name == "object"
                            || path.ends_with("typing.pyi")
                                && matches!(
                                    key.name.as_str(),
                                    "Protocol" | "Generic" | "TypedDict" | "NamedTuple"
                                ));
                    (!implicit).then_some(key)
                })
                .collect::<Vec<_>>()
        });
        // A base ty cannot name as a class would silently drop out of the hierarchy.
        let bases = bases.filter(|bases| named && bases.len() >= class_bases);

        let index = semantic_index(db, model.program_file());
        let scope = index.node_scope(NodeWithScopeRef::Class(class));
        let mut functions = BTreeMap::new();
        let mut class_variables = HashSet::new();
        self.declarations(model, &class.body, &mut functions, &mut class_variables);
        // ty lists every `self.x` a method mentions, and its public surface does not
        // say which are written, so that one bit comes from the syntax.
        let owner = class.name.as_str();
        let mut stored = HashMap::new();
        instance_stores(owner, &class.body, &functions, &mut stored);
        let mut written = BTreeSet::new();
        for method in attribute_scopes(db, scope.to_scope_id(db, model.program_file())) {
            for member in index.place_table(method).members() {
                if let Some(name) = member.as_instance_attribute() {
                    let name = mangled(name, owner);
                    if stored.contains_key(&name) {
                        written.insert(name);
                    }
                }
            }
        }

        let mut names = Vec::new();
        let mut abstract_names = HashSet::new();
        let mut seen = HashSet::new();
        for symbol in index.place_table(scope).symbols() {
            if !symbol.is_bound() && !symbol.is_declared() {
                continue;
            }
            let spelled = symbol.name().to_string();
            let name = mangled(&spelled, owner);
            seen.insert(name.clone());
            let (kind, instance) = if let Some((kind, abstract_method)) = functions.get(&spelled) {
                if *abstract_method {
                    abstract_names.insert(name.clone());
                }
                (*kind, false)
            } else {
                let field = !class_variables.contains(&spelled)
                    && symbol.is_declared()
                    && (!symbol.is_bound() || kinds.dataclass);
                if field {
                    (Some(MemberKind::InstanceAttribute), true)
                } else {
                    (Some(MemberKind::ClassAttribute), written.contains(&name))
                }
            };
            names.push((name, kind, instance));
        }
        for name in written {
            if !seen.contains(&name) {
                names.push((name, Some(MemberKind::InstanceAttribute), true));
            }
        }
        let types = stored
            .into_iter()
            .filter_map(|(name, attribute)| {
                let ty = static_member_type_for_attribute(model, attribute)?;
                Some((name, ty.display(db, &env).to_string()))
            })
            .collect();
        Local {
            bases,
            types,
            names,
            abstract_names,
            kinds,
        }
    }

    /// Collects method kinds and `ClassVar` names, including those in class-body branches.
    fn declarations(
        &self,
        model: &SemanticModel<'a>,
        body: &[ast::Stmt],
        functions: &mut BTreeMap<String, (Option<MemberKind>, bool)>,
        class_variables: &mut HashSet<String>,
    ) {
        for statement in body {
            match statement {
                ast::Stmt::FunctionDef(function) => {
                    let mut kind = Some(MemberKind::Method);
                    let mut abstract_method = false;
                    for decorator in &function.decorator_list {
                        let expression = &decorator.expression;
                        if let Some(attribute) = expression.as_attribute_expr()
                            && matches!(attribute.attr.as_str(), "setter" | "deleter")
                        {
                            kind = Some(MemberKind::Property);
                            continue;
                        }
                        match self.target(model, expression) {
                            Some(target) if target.is("builtins", "property") => {
                                kind = Some(MemberKind::Property);
                            }
                            Some(target) if target.is("builtins", "classmethod") => {
                                kind = Some(MemberKind::ClassMethod);
                            }
                            Some(target) if target.is("builtins", "staticmethod") => {
                                kind = Some(MemberKind::StaticMethod);
                            }
                            Some(target) if target.is("abc", "abstractmethod") => {
                                abstract_method = true;
                            }
                            Some(target) if target.typing("overload") => {}
                            Some(target) if target.typing("override") => {}
                            Some(target) if target.typing("final") => {}
                            _ => kind = None,
                        }
                    }
                    functions.insert(function.name.to_string(), (kind, abstract_method));
                }
                ast::Stmt::AnnAssign(assign) => {
                    let annotation = assign
                        .annotation
                        .as_subscript_expr()
                        .map_or(&*assign.annotation, |subscript| &*subscript.value);
                    if let Some(name) = assign.target.as_name_expr()
                        && self
                            .target(model, annotation)
                            .is_some_and(|target| target.typing("ClassVar"))
                    {
                        class_variables.insert(name.id.to_string());
                    }
                }
                ast::Stmt::If(branch) => {
                    self.declarations(model, &branch.body, functions, class_variables);
                    for clause in &branch.elif_else_clauses {
                        self.declarations(model, &clause.body, functions, class_variables);
                    }
                }
                _ => {}
            }
        }
    }

    /// C3 linearization of `key` over ty's direct bases, starting with `key`.
    fn order(&self, key: &ClassKey, depth: usize) -> Option<Vec<ClassKey>> {
        if depth > 64 {
            return None;
        }
        let bases = self.local(key)?.bases?;
        let mut sequences = bases
            .iter()
            .map(|base| self.order(base, depth + 1))
            .collect::<Option<Vec<_>>>()?;
        sequences.push(bases);
        let mut order = vec![key.clone()];
        loop {
            sequences.retain(|sequence| !sequence.is_empty());
            if sequences.is_empty() {
                return Some(order);
            }
            let next = sequences
                .iter()
                .map(|sequence| &sequence[0])
                .find(|head| sequences.iter().all(|other| !other[1..].contains(head)))?
                .clone();
            for sequence in &mut sequences {
                if sequence[0] == next {
                    sequence.remove(0);
                }
            }
            order.push(next);
        }
    }

    fn facts(&self, key: &ClassKey) -> Option<ClassFacts> {
        let own = self.local(key)?;
        let order = self.order(key, 0);
        let mut kinds = own.kinds;
        let mut members = BTreeMap::<String, Member>::new();
        let mut resolved = HashSet::new();
        let mut types = BTreeMap::new();
        let mut declared = Vec::<Vec<String>>::new();
        // A property anywhere in the lookup order receives `self.x = ...`, so
        // such a store creates no instance attribute.
        let mut properties = HashSet::new();
        for class in order.as_deref().unwrap_or(std::slice::from_ref(key)) {
            if !class.stub {
                properties.extend(
                    self.local(class)?
                        .names
                        .into_iter()
                        .filter(|(_, kind, _)| *kind == Some(MemberKind::Property))
                        .map(|(name, ..)| name),
                );
            }
        }
        for class in order.as_deref().unwrap_or(std::slice::from_ref(key)) {
            if class.stub {
                kinds.enumeration |= class.name == "Enum";
                continue;
            }
            let local = self.local(class)?;
            kinds.named_tuple |= local.kinds.named_tuple;
            kinds.typed_dict |= local.kinds.typed_dict;
            kinds.dataclass |= local.kinds.dataclass;
            for (name, ty) in local.types {
                types.entry(name).or_insert(ty);
            }
            declared.push(
                local
                    .names
                    .iter()
                    .filter(|(_, _, instance)| *instance)
                    .map(|(name, ..)| name.clone())
                    .collect(),
            );
            for (name, kind, instance) in local.names {
                if kind == Some(MemberKind::InstanceAttribute) && properties.contains(&name) {
                    continue;
                }
                if resolved.insert(name.clone()) && local.abstract_names.contains(&name) {
                    kinds.abstract_class = true;
                }
                members
                    .entry(name)
                    .and_modify(|member| member.instance |= instance)
                    .or_insert_with(|| Member {
                        kind,
                        owner: class.clone(),
                        instance,
                    });
            }
        }
        // Fields in the order a dataclass declares them: base classes first.
        let mut field_order = Vec::new();
        for name in declared.into_iter().rev().flatten() {
            if !field_order.contains(&name) {
                field_order.push(name);
            }
        }
        Some(ClassFacts {
            types,
            field_order,
            ancestors: order.map(|order| order.into_iter().skip(1).collect()),
            members,
            kinds,
        })
    }
}

/// The attribute name Python stores for `name` written inside class `owner`.
fn mangled(name: &str, owner: &str) -> String {
    let owner = owner.trim_start_matches('_');
    if name.starts_with("__") && !name.ends_with("__") && !owner.is_empty() {
        format!("_{owner}{name}")
    } else {
        name.to_owned()
    }
}

/// Attributes that the class's instance methods assign or declare on their
/// receiver. Writes through an alias or `setattr` are not seen.
fn instance_stores<'n>(
    owner: &str,
    body: &'n [ast::Stmt],
    functions: &BTreeMap<String, (Option<MemberKind>, bool)>,
    found: &mut HashMap<String, &'n ast::ExprAttribute>,
) {
    for statement in body {
        match statement {
            ast::Stmt::FunctionDef(function) => {
                let name = function.name.as_str();
                let on_class = matches!(
                    name,
                    "__new__" | "__init_subclass__" | "__class_getitem__"
                ) || matches!(
                    functions.get(name),
                    Some((Some(MemberKind::ClassMethod | MemberKind::StaticMethod), _))
                );
                let parameters = &function.parameters;
                if !on_class
                    && let Some(receiver) =
                        parameters.posonlyargs.first().or(parameters.args.first())
                {
                    Stored {
                        owner,
                        receiver: receiver.name().as_str(),
                        found,
                    }
                    .visit_body(&function.body);
                }
            }
            ast::Stmt::If(branch) => {
                instance_stores(owner, &branch.body, functions, found);
                for clause in &branch.elif_else_clauses {
                    instance_stores(owner, &clause.body, functions, found);
                }
            }
            _ => {}
        }
    }
}

struct Stored<'s, 'n> {
    owner: &'s str,
    receiver: &'s str,
    /// The first store of each attribute.
    found: &'s mut HashMap<String, &'n ast::ExprAttribute>,
}

impl<'n> Visitor<'n> for Stored<'_, 'n> {
    fn visit_expr(&mut self, expression: &'n ast::Expr) {
        if let Some(attribute) = expression.as_attribute_expr()
            && attribute.ctx.is_store()
            && attribute
                .value
                .as_name_expr()
                .is_some_and(|name| name.id.as_str() == self.receiver)
        {
            self.found
                .entry(mangled(&attribute.attr, self.owner))
                .or_insert(attribute);
        }
        walk_expr(self, expression);
    }
}

/// The key of a top-level class statement in a compiled module.
fn source_key(session: &Session, module: usize, node: &ast::StmtClassDef) -> Option<ClassKey> {
    Some(ClassKey {
        file: session.class_file(module)?,
        range: node.name.range(),
        name: node.name.to_string(),
        stub: false,
    })
}

/// ty's facts for a class statement of a compiled module.
pub(crate) fn class_facts(
    session: &Session,
    module: usize,
    node: &ast::StmtClassDef,
) -> Option<ClassFacts> {
    Reader { session }.facts(&source_key(session, module, node)?)
}

/// The annotation for the type ty infers for the expression at `range`, for a
/// field without a written one. Only spellings made of builtin names, `None`
/// and `|` are returned; their node ranges are all `range`.
pub(crate) fn value_annotation(
    session: &Session,
    module: usize,
    range: TextRange,
) -> Option<ast::Expr> {
    struct Find<'n> {
        range: TextRange,
        found: Option<&'n ast::Expr>,
    }
    impl<'n> Visitor<'n> for Find<'n> {
        fn visit_expr(&mut self, expression: &'n ast::Expr) {
            if self.found.is_none() && expression.range() == self.range {
                self.found = Some(expression);
            } else if self.found.is_none() {
                walk_expr(self, expression);
            }
        }
    }
    let model = session.class_model(session.class_file(module)?);
    let parsed = ruff_db::parsed::parsed_module(model.db(), model.python_file()).load(model.db());
    let mut find = Find { range, found: None };
    find.visit_body(&parsed.syntax().body);
    let ty = find.found?.inferred_type(&model)?;
    let spelling = ty
        .display(model.db(), &model.program_environment())
        .to_string();
    let mut annotation = *ruff_python_parser::parse_expression(&spelling)
        .ok()?
        .into_syntax()
        .body;
    plain_annotation(&annotation).then(|| {
        ruff_python_ast::relocate::relocate_expr(&mut annotation, range);
        annotation
    })
}

fn plain_annotation(annotation: &ast::Expr) -> bool {
    match annotation {
        ast::Expr::Name(name) => {
            matches!(name.id.as_str(), "int" | "str" | "float" | "bool" | "bytes")
        }
        ast::Expr::Subscript(subscript) => {
            let Some(container) = subscript.value.as_name_expr() else {
                return false;
            };
            let items = match &*subscript.slice {
                ast::Expr::Tuple(tuple) => tuple.elts.iter().collect::<Vec<_>>(),
                item => vec![item],
            };
            matches!(container.id.as_str(), "list" | "set" | "dict" | "tuple")
                && items.into_iter().all(plain_annotation)
        }
        ast::Expr::BinOp(union) if union.op == ast::Operator::BitOr => [&union.left, &union.right]
            .into_iter()
            .all(|side| side.is_none_literal_expr() || plain_annotation(side)),
        _ => false,
    }
}

/// The comparison for a whole program. A refused class does not stop the others
/// from being compared.
pub(crate) fn check(graph: &SourceGraph) -> Vec<String> {
    match Classes::survey(graph) {
        Ok(classes) => differences(graph, &classes),
        Err(error) => vec![format!("unknown: nothing compared: {error}")],
    }
}

/// Compares ty's facts with Imre's derivation for every class Imre accepted.
/// Each line is one disagreement, or one fact ty could not supply.
pub(crate) fn differences(graph: &SourceGraph, classes: &Classes<'_>) -> Vec<String> {
    let mut report = Vec::new();
    // A class without a layout cannot be compared; say so instead of passing it.
    for (module_id, module) in graph.modules.iter().enumerate() {
        if module.bundled {
            continue;
        }
        for (statement, node) in module.parsed.syntax().body.iter().enumerate() {
            let definition = DefinitionId {
                module: module_id,
                statement,
            };
            if let ast::Stmt::ClassDef(node) = node
                && graph.includes(definition)
                && !classes.ids.contains_key(&definition)
                && !classes.exceptions.contains_key(&definition)
            {
                report.push(format!(
                    "{} ({}): unknown: not compared, Imre has no layout",
                    node.name,
                    module.path.display()
                ));
            }
        }
    }
    for class in &classes.definitions {
        let module = &graph.modules[class.definition.module];
        let line = module.source[..usize::from(class.node.name.start())]
            .matches('\n')
            .count()
            + 1;
        let place = format!("{} ({}:{line})", class.name, module.path.display());
        let facts = class_facts(&graph.session, class.definition.module, &class.node);
        let Some(facts) = facts else {
            report.push(format!(
                "{place}: unknown: ty did not find the class statement"
            ));
            continue;
        };

        match &facts.ancestors {
            None => report.push(format!("{place}: unknown: ancestors")),
            Some(ancestors) => {
                let theirs = ancestors
                    .iter()
                    .filter(|ancestor| !ancestor.stub)
                    .map(|ancestor| ancestor.name.as_str())
                    .collect::<Vec<_>>();
                let ours = class
                    .bases
                    .iter()
                    .map(|&base| classes.definitions[base].name.as_str())
                    .collect::<Vec<_>>();
                if theirs != ours {
                    report.push(format!("{place}: ancestors: ty {theirs:?}, Imre {ours:?}"));
                }
            }
        }

        // Imre keeps source spellings; a private field belongs to the first
        // class along the base chain that has it.
        let spelled = |name: &str| {
            let declaring = class
                .bases
                .iter()
                .rev()
                .map(|&base| &classes.definitions[base])
                .find(|base| base.fields.iter().any(|field| field.name == name))
                .unwrap_or(class);
            mangled(name, &declaring.node.name)
        };
        let fields = class
            .fields
            .iter()
            .filter(|field| !field.name.starts_with('<'))
            .map(|field| (spelled(&field.name), &field.annotation))
            .collect::<Vec<_>>();
        let theirs = facts
            .members
            .iter()
            .filter(|(_, member)| member.instance)
            .map(|(name, _)| name.as_str())
            .collect::<BTreeSet<_>>();
        let ours = fields
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<BTreeSet<_>>();
        if theirs != ours {
            report.push(format!(
                "{place}: fields: only ty {:?}, only Imre {:?}",
                theirs.difference(&ours).collect::<Vec<_>>(),
                ours.difference(&theirs).collect::<Vec<_>>(),
            ));
        }

        for (name, annotation) in &fields {
            let Some(ty) = facts.types.get(name) else {
                continue;
            };
            // Only builtin spellings mean the same thing on both sides.
            let written = ruff_python_parser::parse_expression(ty)
                .ok()
                .map(|parsed| parsed.into_syntax().body);
            if plain_annotation(annotation)
                && let Some(written) = written
                && plain_annotation(&written)
                && ast::comparable::ComparableExpr::from(&*written)
                    != ast::comparable::ComparableExpr::from(*annotation)
            {
                report.push(format!("{place}: field {name}: ty type {ty}"));
            }
        }
        if class.dataclass.is_some() {
            let ordered = facts
                .field_order
                .iter()
                .filter(|name| ours.contains(name.as_str()))
                .collect::<Vec<_>>();
            let compiled = fields.iter().map(|(name, _)| name).collect::<Vec<_>>();
            if theirs == ours && ordered != compiled {
                report.push(format!(
                    "{place}: field order: ty {ordered:?}, Imre {compiled:?}"
                ));
            }
        }

        let mut compiled = HashSet::new();
        for ((method, origin), compiled_kind) in class
            .methods
            .iter()
            .zip(&class.method_origins)
            .zip(&class.method_kinds)
        {
            let declaring = classes
                .ids
                .get(origin)
                .map(|&id| classes.definitions[id].name.as_str());
            let name = mangled(&method.name, declaring.unwrap_or(&class.node.name));
            if !compiled.insert(name.clone()) {
                continue;
            }
            let expected = match compiled_kind {
                MethodKind::Instance => MemberKind::Method,
                MethodKind::Property | MethodKind::PropertySetter => MemberKind::Property,
                MethodKind::Class => MemberKind::ClassMethod,
                MethodKind::Static => MemberKind::StaticMethod,
            };
            match facts.members.get(&name) {
                // Imre gives every class an initializer, written or not.
                None => {
                    if name != "__init__" {
                        report.push(format!(
                            "{place}: method {name}: ty has none, Imre {declaring:?}"
                        ));
                    }
                }
                Some(member) => {
                    if member.kind.is_none() {
                        report.push(format!("{place}: unknown: kind of {name}"));
                    } else if member.kind != Some(expected) {
                        report.push(format!("{place}: method {name}: ty kind {:?}", member.kind));
                    }
                    if declaring != Some(member.owner.name.as_str()) {
                        report.push(format!(
                            "{place}: method {name}: declared by ty {:?}, Imre {declaring:?}",
                            member.owner.name
                        ));
                    }
                }
            }
        }
        for (name, member) in &facts.members {
            if matches!(
                member.kind,
                Some(
                    MemberKind::Method
                        | MemberKind::Property
                        | MemberKind::ClassMethod
                        | MemberKind::StaticMethod
                )
            ) && !compiled.contains(name)
                && !class
                    .abstract_methods
                    .iter()
                    .any(|method| mangled(method, &member.owner.name) == *name)
                && !class
                    .static_bindings
                    .keys()
                    .any(|binding| mangled(binding, &member.owner.name) == *name)
            {
                report.push(format!(
                    "{place}: method {name}: ty declares it on {}, Imre has none",
                    member.owner.name
                ));
            }
        }

        if facts.kinds.dataclass != class.dataclass.is_some() {
            report.push(format!(
                "{place}: dataclass: ty {}, Imre {}",
                facts.kinds.dataclass,
                class.dataclass.is_some()
            ));
        }
        if facts.kinds.enumeration != class.enum_members.is_some() {
            report.push(format!(
                "{place}: enum: ty {}, Imre {}",
                facts.kinds.enumeration,
                class.enum_members.is_some()
            ));
        }
        if facts.kinds.abstract_class != !class.abstract_methods.is_empty() {
            report.push(format!(
                "{place}: abstract: ty {}, Imre {:?}",
                facts.kinds.abstract_class, class.abstract_methods
            ));
        }
        if facts.kinds.protocol || facts.kinds.typed_dict || facts.kinds.named_tuple {
            report.push(format!(
                "{place}: kinds Imre does not model as fixed layouts: {:?}",
                facts.kinds
            ));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPES: &str = r#"
from abc import ABC, abstractmethod
from dataclasses import dataclass
from enum import Enum
from typing import ClassVar, Final

class Shape(ABC):
    LIMIT: Final = 3
    sides: ClassVar[int] = 0

    def __init__(self, name: str) -> None:
        self.name = name

    @abstractmethod
    def area(self) -> float: ...

    @property
    def label(self) -> str:
        return self.name

class Square(Shape):
    def __init__(self, side: float) -> None:
        super().__init__("square")
        self.side = side

    def area(self) -> float:
        return self.side * self.side

    @staticmethod
    def unit() -> "Square":
        return Square(1.0)

    @classmethod
    def named(cls) -> str:
        return "square"

class Colour(Enum):
    RED = "red"

@dataclass
class Point:
    x: int
    y: int = 0

    def shifted(self) -> int:
        return self.x + self.y

class Loud:
    def shout(self) -> str:
        return "!"

class Named:
    def __init__(self, name: str) -> None:
        self.name = name

class Both(Named, Loud):
    pass

class Error(Exception):
    pass

print(Square.unit().area(), Colour.RED.value, Point(1).shifted(), Both("b").shout())
"#;

    /// One program with a refused class still compares the classes before it.
    #[test]
    fn a_refused_class_is_reported_not_skipped() {
        let mut graph = SourceGraph::single(include_str!(
            "../../../tests/fixtures/class_review/f05_refused_class_silences_check.py"
        ))
        .unwrap();
        // The loop in `Refused.__init__` is a refusal only of the straight-line rules.
        graph.strict = true;
        let lines = check(&graph);
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("Refused") && line.contains("not compared")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.starts_with("Vault")),
            "{lines:?}"
        );
    }

    fn report(graph: &SourceGraph) -> Option<(usize, Vec<String>)> {
        let classes = Classes::collect(graph).ok()?;
        Some((classes.definitions.len(), differences(graph, &classes)))
    }

    #[test]
    fn ty_agrees_on_class_shapes() {
        let graph = SourceGraph::single(SHAPES).unwrap();
        let (count, differences) = report(&graph).expect("the fixture's layouts are accepted");
        assert!(count >= 7, "{count}");
        assert_eq!(differences, Vec::<String>::new());
    }

    #[test]
    fn stores_that_create_no_instance_attribute_are_not_fields() {
        macro_rules! fixture {
            ($name:literal) => {
                include_str!(concat!("../../../tests/fixtures/class_review/", $name))
            };
        }
        for source in [
            fixture!("f01_class_attr_stored_via_class.py"),
            fixture!("f02_inherited_property_setter.py"),
            fixture!("f03_classmethod_store.py"),
            fixture!("f04_private_field.py"),
        ] {
            let graph = SourceGraph::single(source).unwrap();
            let (_, differences) = report(&graph).expect("the layouts are accepted");
            assert_eq!(differences, Vec::<String>::new(), "{source}");
        }
    }

    /// Prints every disagreement across the repository's examples.
    #[test]
    fn ty_agrees_on_example_classes() {
        // Exact, so an example that stops loading or collecting fails here.
        const COMPARED: usize = 407;
        const SKIPPED: usize = 14;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut checked = 0;
        let mut skipped = 0;
        let mut all = BTreeSet::new();
        for example in std::fs::read_dir(root).unwrap() {
            let Ok(files) = std::fs::read_dir(example.unwrap().path()) else {
                continue;
            };
            for file in files {
                let path = file.unwrap().path();
                if path.extension().is_none_or(|extension| extension != "py") {
                    continue;
                }
                let Ok(graph) = SourceGraph::load(&path, None, &[]) else {
                    skipped += 1;
                    continue;
                };
                let Some((count, differences)) = report(&graph) else {
                    skipped += 1;
                    continue;
                };
                checked += count;
                all.extend(differences);
            }
        }
        assert_eq!((checked, skipped), (COMPARED, SKIPPED));
        // Each known disagreement, without its checkout path.
        let found = all
            .into_iter()
            .map(|line| {
                let class = line.split(' ').next().unwrap_or_default();
                let rest = line.split_once("): ").map_or("", |(_, rest)| rest);
                format!("{class}: {rest}")
            })
            .collect::<BTreeSet<_>>();
        let logging_name =
            |class: &str| format!("{class}: method name: ty kind Some(ClassAttribute)");
        let known = [
            // A custom hash is not kept in Imre's method table.
            "ConfigOverrides: method __hash__: ty declares it on ConfigOverrides, Imre has none",
            // A decorator the facts module does not identify.
            "ConfigOverrides: unknown: kind of patch_config",
            // The bundled HTTP exceptions: Imre keeps the exception base outside the layout chain.
            r#"BadStatusLine: ancestors: ty ["HTTPException"], Imre []"#,
            r#"IncompleteRead: ancestors: ty ["HTTPException"], Imre []"#,
            r#"LineTooLong: ancestors: ty ["HTTPException"], Imre []"#,
            r#"UnknownProtocol: ancestors: ty ["HTTPException"], Imre []"#,
            r#"RemoteDisconnected: ancestors: ty ["BadStatusLine", "HTTPException"], Imre ["BadStatusLine"]"#,
            // Unreviewed: ty sees an instance attribute where Imre's layout has no field.
            r#"HTTPConnection: fields: only ty ["debuglevel"], only Imre []"#,
            r#"HTTPSConnection: fields: only ty ["debuglevel"], only Imre []"#,
            // The bundled HTTP enums are intrinsic to Imre.
            "HTTPMethod: enum: ty false, Imre true",
            "HTTPMethod: method __new__: ty declares it on HTTPMethod, Imre has none",
            "HTTPMethod: method __repr__: ty declares it on HTTPMethod, Imre has none",
            "HTTPStatus: enum: ty false, Imre true",
            "HTTPStatus: method __new__: ty declares it on HTTPStatus, Imre has none",
        ]
        .map(str::to_owned)
        .into_iter()
        // The bundled `name = property(get_name, set_name)` is a plain class binding to ty's index.
        .chain(["FileHandler", "Handler", "NullHandler", "StreamHandler"].map(logging_name))
        .collect::<BTreeSet<_>>();
        assert_eq!(found, known);
    }
}
