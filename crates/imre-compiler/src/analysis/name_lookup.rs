//! Resolve bare names from Python's lexical bindings and the order of eager stores.

use ruff_python_ast::name::Name;
use ty_python_core::SemanticIndex;
use ty_python_core::definition::DefinitionKind;
use ty_python_core::scope::{NodeWithScopeKind, ScopeKind};
use ty_python_core::symbol::ScopedSymbolId;

use super::stores::module_uses;
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameLookup {
    /// Reads a builtin or the initial value provided by the module loader.
    Implicit,
    /// May read the module binding. Initialization must check that it has run.
    Global,
    /// Searches a possibly bound class local before falling back to globals.
    ClassLocal,
    Slot, // a function local or a closure cell, even when uninitialized
}

/// Find the class that supplies the cell, and the frame that performs the load.
/// Class bodies read their own namespace. Methods, lambdas and generators can
/// close over the defining class, even through intermediate functions.
pub(super) fn class_closure(
    index: &SemanticIndex<'_>,
    scope: FileScopeId,
    name: &str,
) -> Option<(FileScopeId, FileScopeId)> {
    let mut frame = None;
    for (id, ancestor) in index.ancestor_scopes(scope) {
        if id != scope && ancestor.kind() == ScopeKind::Class {
            // A comprehension inlined directly into a class does not capture it.
            return Some((id, frame?));
        }
        if index
            .place_table(id)
            .symbol_by_name(name)
            .is_some_and(|s| s.is_local() || s.is_global())
        {
            return None;
        }
        if !ancestor.is_eager()
            || matches!(
                ancestor.node(),
                NodeWithScopeKind::Class(_) | NodeWithScopeKind::GeneratorExpression(_)
            )
        {
            frame.get_or_insert(id);
        }
    }
    None
}

pub(super) fn lookup(
    index: &SemanticIndex<'_>,
    scope: FileScopeId,
    id: ScopedSymbolId,
) -> NameLookup {
    let name = index.place_table(scope).symbol(id).name();
    if stores::implicit_cell(name) && class_closure(index, scope, name).is_some() {
        NameLookup::Slot
    } else if index.symbol_resolves_to_global_scope(id, scope) {
        NameLookup::Global
    } else if index.scope(scope).kind() == ScopeKind::Class
        && index.place_table(scope).symbol(id).is_local()
    {
        // An unbound class local reads from globals instead.
        NameLookup::ClassLocal
    } else {
        NameLookup::Slot
    }
}

fn deferred(index: &SemanticIndex<'_>, scope: FileScopeId) -> bool {
    // Ty considers all comprehensions eager. At runtime a generator resumes
    // later. Its first iterable already belongs to the enclosing scope.
    index.ancestor_scopes(scope).any(|(_, s)| {
        !s.is_eager() || matches!(s.node(), NodeWithScopeKind::GeneratorExpression(_))
    })
}

pub(crate) fn is_builtin_name(name: &str) -> bool {
    ruff_python_stdlib::builtins::is_python_builtin(name, crate::PYTHON_VERSION.minor, false)
        // The loader supplies these even when the module never assigns them.
        && !matches!(name, "__name__" | "__doc__" | "__spec__" | "__package__" | "__loader__")
}

/// Places where an eager read can precede a store without a control-flow
/// proof. Inside a compound statement the store might be loop-carried,
/// including through a finally suite.
#[derive(PartialEq, Eq, salsa::SalsaValue)]
struct Write {
    statement: TextSize,
    before_store: Option<TextRange>,
    enclosing_if: Option<usize>,
}

fn precedes_stores(
    read: TextRange,
    stores: Option<&[Write]>,
    deferred: bool,
    type_guards: &[usize],
) -> bool {
    stores.is_some_and(|stores| {
        stores.iter().all(|w| {
            w.enclosing_if
                .is_some_and(|n| type_guards.binary_search(&n).is_ok())
                || !deferred
                    && (read.end() <= w.statement
                        || w.before_store.is_some_and(|r| r.contains_range(read)))
        })
    })
}

pub(super) fn stores_to<'db>(
    db: &'db dyn Db,
    index: &'db SemanticIndex<'db>,
    scope: FileScopeId,
    id: ScopedSymbolId,
) -> impl Iterator<Item = &'db DefinitionKind<'db>> {
    index
        .use_def_map(db, scope)
        .definitions_with_usage()
        .filter(move |(_, def, _)| def.place(db) == id.into())
        .map(move |(_, def, _)| def.kind(db))
        .filter(|kind| !matches!(kind, DefinitionKind::AnnotatedAssignment(a) if !a.has_value()))
}

#[salsa::tracked(returns(ref))]
fn writes(db: &dyn Db, file: File, scope: FileScopeId, name: Name) -> Option<Vec<Write>> {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let table = index.place_table(scope);
    let Some(id) = table
        .symbol_id(name.as_str())
        .filter(|id| table.symbol(*id).is_bound())
    else {
        return Some(Vec::new());
    };
    let parsed = ruff_db::parsed::parsed_module(db, db.program_file(file).python_file(db)).load(db);
    let suite = match index.scope(scope).node() {
        NodeWithScopeKind::Module => parsed.suite(),
        NodeWithScopeKind::Class(c) => c.node(&parsed).body(),
        _ => return None,
    };
    let mut result = Vec::new();
    for kind in stores_to(db, index, scope, id) {
        let target = kind.target_range(&parsed);
        let n = suite.partition_point(|s| s.end() <= target.start());
        let stmt = suite.get(n).filter(|s| s.range().contains_range(target))?;
        let before_store = match (stmt.classify(), kind) {
            (ruff_python_ast::StmtKind::Assign(a), DefinitionKind::Assignment(d))
                if a.value().is_same_node(d.value(&parsed)) =>
            {
                Some(a.value().range())
            }
            (ruff_python_ast::StmtKind::AnnAssign(a), DefinitionKind::AnnotatedAssignment(_))
                if target == a.target().range() =>
            {
                a.value().map(|e| e.range())
            }
            (ruff_python_ast::StmtKind::FunctionDef(f), DefinitionKind::Function(_))
                if target == f.name().range() =>
            {
                Some(stmt.range())
            }
            (ruff_python_ast::StmtKind::ClassDef(c), DefinitionKind::Class(_))
                if target == c.name().range() =>
            {
                Some(stmt.range())
            }
            _ => None,
        };
        result.push(Write {
            statement: stmt.start(),
            before_store,
            enclosing_if: matches!(stmt.classify(),ruff_python_ast::StmtKind::If(g) if g.test().end() <= target.start())
                .then_some(n),
        });
    }
    (!result.is_empty()).then_some(result)
}

impl Session {
    /// Zero-argument super also reads the class cell, along with the
    /// first argument of its own frame.
    pub(crate) fn class_cell(&self, module: usize, expression: &Expr) -> Option<TextRange> {
        let operands = self.operand_types(module);
        let parsed = operands.parsed();
        let (read, scope, file) = operands.original_operand(&parsed, *expression)?;
        let index = ty_python_core::semantic_index(&self.db, file);
        let (class, frame) = class_closure(index, scope, "__class__")?;
        match read.as_name_expr()?.id() {
            "__class__" => {}
            "super" if index.class_definition_of_method(&self.db, frame).is_some() => {}
            _ => return None,
        }
        Some(index.scope(class).node().as_class()?.node(&parsed).range())
    }

    pub(crate) fn name_lookup(
        &self,
        module: usize,
        expression: &Expr,
        type_guards: &[usize],
        strip_docstrings: bool,
    ) -> Option<NameLookup> {
        // Forwarded or synthesized operands may carry another node's index.
        let operands = self.operand_types(module);
        let parsed = operands.parsed();
        let (name_use, scope, file) = operands.original_operand(&parsed, *expression)?;
        let name = name_use.as_name_expr()?;
        // Bytecode creates these bindings in the class namespace even
        // when the source contains no assignment for the symbol table.
        if name.id().starts_with("__")
            && !scope.is_global()
            && let NodeWithScopeKind::Class(class) = ty_python_core::semantic_index(&self.db, file)
                .scope(scope)
                .node()
            && match name.id() {
                "__module__" | "__qualname__" | "__firstlineno__" => true,
                "__type_params__" => class.node(&parsed).type_params().is_some(),
                "__doc__" => {
                    !strip_docstrings
                        && matches!(
                            class.node(&parsed).body().first().map(|s|s.classify()),
                            Some(ruff_python_ast::StmtKind::Expr(e)) if e.value().is_string_literal_expr()
                        )
                }
                _ => false,
            }
        {
            return Some(NameLookup::ClassLocal);
        }
        let uses = module_uses(&self.db, self.files[module])
            .get(name.id())
            .filter(|u| u.implicit);
        if uses.is_some_and(|u| !u.shadowed) {
            return Some(NameLookup::Implicit);
        }
        let index = ty_python_core::semantic_index(&self.db, file);
        let table = index.place_table(scope);
        let id = table.symbol_id(name.id())?;
        let precedes_writes = |owner, deferred: bool, guards: &[usize]| {
            let stores = writes(&self.db, self.files[module], owner, name.id().into());
            precedes_stores(name_use.range(), stores.as_deref(), deferred, guards)
        };
        Some(match lookup(index, scope, id) {
            NameLookup::Slot => NameLookup::Slot,
            NameLookup::ClassLocal if !precedes_writes(scope, false, &[]) => NameLookup::ClassLocal,
            // With a nested global write, a call in this expression could
            // already have installed the binding.
            _ if uses.is_some_and(|u| !u.nested_write)
                && precedes_writes(FileScopeId::global(), deferred(index, scope), type_guards) =>
            {
                NameLookup::Implicit
            }
            _ => NameLookup::Global,
        })
    }

    /// Can an import still rely on the namespace as the loader created it?
    pub(crate) fn import_precedes_stores(
        &self,
        module: usize,
        name: &str,
        at: TextSize,
        type_guards: &[usize],
    ) -> bool {
        module_uses(&self.db, self.files[module])
            .get(name)
            .is_none_or(|u| !u.nested_write)
            && precedes_stores(
                TextRange::empty(at),
                writes(
                    &self.db,
                    self.files[module],
                    FileScopeId::global(),
                    name.into(),
                )
                .as_deref(),
                false,
                type_guards,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(session: &Session, module: usize) -> Vec<bool> {
        let mut reads = Vec::new();
        ruff_python_ast::helpers::any_over_body(
            session.parsed(session.files[module]).suite(),
            |e| {
                if matches!(e.classify(), ruff_python_ast::ExprKind::Name(n) if n.id()=="ord" && n.ctx().is_load())
                {
                    reads.push((
                        e.start(),
                        session.name_lookup(module, &e, &[], false) == Some(NameLookup::Implicit),
                    ));
                }
                false
            },
        );
        reads.sort_unstable();
        reads.into_iter().map(|(_, builtin)| builtin).collect()
    }

    #[test]
    fn lookups_follow_the_scope_and_time_of_execution() {
        let cases: &[(&str, &[bool])] = &[
            ("def f(ord): pass\ndef g(): return ord\n", &[true]),
            (
                "def f(x=ord): return ord\nord = f\nord\n",
                &[true, false, false],
            ),
            ("def f():\n    def g(): return ord\n    ord = g\n", &[false]),
            ("def f():\n    return ord\n    ord: int\n", &[false]),
            ("[ord for ord in ord]\n", &[false, true]),
            ("[ord for x in xs]\nord = other\n", &[true]),
            ("(ord for x in ord)\nord = other\n", &[false, true]),
            (
                "class C:\n    before = ord\n    ord = other\n    after = ord\n    def f(self): return ord\n",
                &[true, false, true],
            ),
            (
                "def write():\n    global ord\n    ord = other\ndef f(): return ord\n",
                &[false],
            ),
            (
                "for x in xs:\n    [ord for y in ys]\n    ord = other\n",
                &[false],
            ),
            ("if flag: ord = other\nord\n", &[false]),
            ("from unknown import ord\nord\n", &[false]),
            ("from builtins import ord\nord\n", &[false]),
        ];
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        for (module, (src, expected)) in cases.iter().enumerate() {
            session
                .add(
                    &root.join(format!("m{module}.py")),
                    src,
                    crate::SourceKind::File,
                )
                .unwrap();
            assert_eq!(answers(&session, module), *expected, "{src}");
        }
    }

    #[test]
    fn a_node_index_or_companion_stub_is_not_binding_evidence() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .write_file("/project/m.pyi", "def ord(s: str) -> int: ...\n")
            .unwrap();
        let parsed = session
            .add(&root.join("m.py"), "len\nord\n", crate::SourceKind::File)
            .unwrap();
        assert_eq!(answers(&session, 0), [true]);
        let original = parsed.suite().at(0).as_expr_stmt().unwrap().value();
        // A detached subtree can reuse scope facts even when its local
        // slot has changed, but a new load at the same span cannot.
        let mut projected = ruff_python_ast::Builder::for_rewrite();
        crate::syntax::load(&mut projected, original.range(), "padding");
        let copy = projected.copy_node(original);
        let copy = projected.finish_tree(copy);
        assert_eq!(
            session.name_lookup(0, &copy.root(), &[], false),
            Some(NameLookup::Implicit)
        );
        let mut builder = ruff_python_ast::Builder::for_rewrite();
        let root = crate::syntax::load(&mut builder, original.range(), "ord");
        let unrelated = builder.finish_tree(root);
        assert_eq!(session.name_lookup(0, &unrelated.root(), &[], false), None);
        session.write_file("/project/m.pyi", "").unwrap();
        session
            .write_file("/project/m.py", "from dependency import ord\nord\n")
            .unwrap();
        assert_eq!(answers(&session, 0), [false]);
    }
}
