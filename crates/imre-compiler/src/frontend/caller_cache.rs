//! Reuses final function bodies across edits to explicitly typed scalar defaults.
//! Every other source edit changes the structural key and starts a fresh lowering.

use std::path::PathBuf;

use super::*;
use crate::{analysis::CheckedDiagnostic, types::ShapePrefix};

pub(super) type DefaultId = (usize, usize);

#[derive(PartialEq)]
struct Structure {
    root: PathBuf,
    entry: ModuleId,
    // Logical and canonical file identities, qualified module name and source with defaults masked.
    modules: Vec<(PathBuf, PathBuf, String, String)>,
    missing: Vec<PathBuf>,
}

struct Revision {
    structure: Structure,
    holes: Vec<Vec<TextRange>>,
}

impl Revision {
    fn from_graph(graph: &SourceGraph) -> Option<Self> {
        if graph.reachable_only()
            || graph.command_startup.is_some()
            || graph.session.has_extension_roots()
        {
            return None;
        }
        let mut holes = vec![Vec::new(); graph.modules.len()];
        let mut has_defaults = false;
        let mut masked = HashMap::new();
        for (module_id, module) in graph.modules.iter().enumerate() {
            let mut hash = blake3::Hasher::new();
            let mut previous = 0;
            for node in module.parsed.syntax().body() {
                let ast::StmtKind::FunctionDef(function) = node.classify() else {
                    continue;
                };
                if function.returns().is_none()
                    || !function.decorator_list().is_empty()
                    || !function
                        .parameters()
                        .iter_non_variadic()
                        .all(|p| p.annotation().is_some())
                {
                    continue;
                }
                for parameter in function.parameters().iter_non_variadic() {
                    let (Some(ast::ExprKind::Name(ty)), Some(default)) = (
                        parameter.annotation().map(|e| e.classify()),
                        parameter.default(),
                    ) else {
                        continue;
                    };
                    let tag = match (ty.id(), default.classify()) {
                        ("bool", ast::ExprKind::BooleanLiteral(_)) => 0,
                        ("int", ast::ExprKind::NumberLiteral(n))
                            if matches!(n.value(), ast::Number::Int(_)) =>
                        {
                            1
                        }
                        _ => continue,
                    };
                    let start = usize::from(default.start());
                    let end = usize::from(default.end());
                    // Length framing keeps literal holes distinct from source bytes and from one another.
                    hash.update(&(start - previous).to_le_bytes());
                    hash.update(&module.source.as_bytes()[previous..start]);
                    hash.update(&[tag]);
                    // A wider default shifts traceback columns in a one-line suite.
                    if function.body().first().is_some_and(|first| {
                        !module.source[end..first.start().to_usize()].contains('\n')
                    }) {
                        hash.update(&(end - start).to_le_bytes());
                    }
                    holes[module_id].push(default.range());
                    has_defaults = true;
                    previous = end;
                }
            }
            if previous != 0 {
                hash.update(&(module.source.len() - previous).to_le_bytes());
                hash.update(&module.source.as_bytes()[previous..]);
                masked.insert(module_id, hash.finalize().to_hex().to_string());
            }
        }
        if !has_defaults {
            return None;
        }
        // Files without holes already have a byte digest from the fresh loader.
        let modules = graph
            .inputs
            .files
            .iter()
            .zip(&graph.modules)
            .enumerate()
            .map(|(id, ((path, identity, digest), module))| {
                (
                    path.clone(),
                    identity.clone(),
                    module.name.clone(),
                    masked.remove(&id).unwrap_or_else(|| digest.clone()),
                )
            })
            .collect();
        Some(Self {
            holes,
            structure: Structure {
                root: graph.session.root.clone(),
                entry: graph.entry,
                modules,
                missing: graph.inputs.missing.clone(),
            },
        })
    }
}

// A cached body may refer to existing compiler IDs. It must not allocate types, helpers, or
// regex descriptors that later functions rely on, or rely on an unrecorded semantic query.
#[derive(Clone, Copy, PartialEq)]
struct Context {
    shapes: usize,
    helpers: usize,
    globals: usize,
    class_bindings: usize,
}

impl Context {
    fn new(checker: &Checker<'_>) -> Self {
        Self {
            shapes: checker.types.shape_count(),
            helpers: checker.helpers.len(),
            globals: checker.globals.types().len(),
            class_bindings: checker.globals.class_data.borrow().binding_count(),
        }
    }
}

#[derive(PartialEq)]
enum ScalarDefault {
    Int(String),
    Bool(bool),
}

struct CachedBody {
    context: Context,
    body: LoweredBody,
    module: ModuleId,
    proofs: Vec<CheckedDiagnostic>,
}

impl CachedBody {
    /// Between scalar defaults the structural key guarantees byte-identical text.
    /// Move both ends of a proof with their respective sources. A site crossing
    /// a changed default needs a fresh check.
    fn relocate(&mut self, old: &Revision, new: &Revision) -> bool {
        let relocate = |module: usize, site: &mut TextRange| {
            let holes = &old.holes[module];
            let prior = holes.partition_point(|hole| hole.end() <= site.start());
            if holes
                .get(prior)
                .is_some_and(|hole| hole.start() < site.end())
            {
                return false;
            }
            if prior > 0 {
                let offset = site.start() - holes[prior - 1].end();
                *site = TextRange::at(new.holes[module][prior - 1].end() + offset, site.len());
            }
            true
        };
        self.proofs.iter_mut().all(|proof| match proof {
            CheckedDiagnostic::NativeOperand {
                operand,
                module,
                annotation,
            } => relocate(self.module, operand) && relocate(*module, annotation),
            CheckedDiagnostic::NativeReturn(operand) => relocate(self.module, operand),
            _ => false,
        })
    }
}

#[derive(Default)]
pub(crate) struct CallerCache {
    revision: Option<Revision>,
    changed: HashSet<DefaultId>,
    defaults: HashMap<DefaultId, ScalarDefault>,
    shapes: ShapePrefix,
    abi: Vec<Type>,
    bodies: HashMap<usize, CachedBody>,
}

impl CallerCache {
    /// Compares all current inputs before inspecting a single saved body.
    pub(crate) fn prepare(&mut self, graph: &SourceGraph) -> Option<&mut Self> {
        let Some(current) = Revision::from_graph(graph) else {
            *self = Self::default();
            return None;
        };
        if self
            .revision
            .as_ref()
            .is_none_or(|previous| previous.structure != current.structure)
        {
            self.bodies.clear();
        } else if let Some(old) = &self.revision
            && old.holes != current.holes
        {
            self.bodies.retain(|_, body| body.relocate(old, &current));
        }
        self.revision = Some(current);
        Some(self)
    }

    /// Nominal IDs follow source order. Check all inferred ABI slots and module-global types
    /// as well, since a saved function can address them by their numeric index.
    pub(super) fn validate_abi(
        &mut self,
        definitions: &[FunctionDefinition<'_>],
        globals: &ModuleValues,
    ) {
        let mut defaults = HashMap::new();
        for (_, _, signature) in definitions {
            for (index, param) in signature.params.iter().enumerate() {
                let value = match param.default.as_ref().map(|value| &value.kind) {
                    Some(ExprKind::Int(value)) => ScalarDefault::Int(value.clone()),
                    Some(ExprKind::Bool(value)) => ScalarDefault::Bool(*value),
                    _ => continue,
                };
                defaults.insert((signature.id, index), value);
            }
        }
        self.changed.clear();
        self.changed.extend(
            self.defaults
                .iter()
                .filter_map(|(id, old)| (defaults.get(id) != Some(old)).then_some(*id)),
        );
        self.defaults = defaults;
        let global_types = globals.types();
        let slots = global_types
            .iter()
            .copied()
            .chain(definitions.iter().flat_map(|(_, _, signature)| {
                signature
                    .params
                    .iter()
                    .map(|p| p.ty)
                    .chain(std::iter::once(signature.returns))
            }));
        if !self.abi.iter().copied().eq(slots.clone()) {
            self.bodies.clear();
            self.abi = slots.collect();
        }
    }

    pub(super) fn body(
        &mut self,
        mut checker: Checker<'_>,
        definition: ast::StmtFunctionDef<'_>,
        signature: &Signature,
    ) -> BodyResult {
        let before = Context::new(&checker);
        if let Some(CachedBody {
            context,
            body,
            proofs,
            ..
        }) = self.bodies.get(&signature.id)
            && before == *context
            && checker.types.matches_prefix(&self.shapes)
            && body
                .facts
                .default_reads
                .as_ref()
                .is_some_and(|reads| reads.iter().all(|id| !self.changed.contains(id)))
        {
            for &proof in proofs {
                checker.graph.checked_native_type(checker.module, proof);
            }
            return Ok((body.clone(), HashMap::new()));
        }
        let (types, helpers, globals, session) = (
            checker.types,
            checker.helpers,
            checker.globals,
            &checker.graph.session,
        );
        let graph = checker.graph;
        let module = checker.module;
        let diagnostics = graph.checked_diagnostic_count(module);
        let hints = session.hint_reads();
        checker.default_reads = Some(Vec::new());
        let (body, sums) = lower_body(checker, definition, signature)?;
        if body.facts.default_reads.is_some()
            && !body.facts.calls.is_empty()
            && sums.is_empty()
            && before.shapes == types.shape_count()
            && before.helpers == helpers.len()
            && before.globals == globals.types().len()
            && before.class_bindings == globals.class_data.borrow().binding_count()
            && hints == session.hint_reads()
            && let Some(proofs) = graph.native_proofs_since(module, diagnostics)
        {
            self.bodies.insert(
                signature.id,
                CachedBody {
                    context: before,
                    body: body.clone(),
                    module,
                    proofs,
                },
            );
        } else {
            self.bodies.remove(&signature.id);
        }
        Ok((body, sums))
    }

    pub(super) fn finish(&mut self, types: &Types) {
        if !self.bodies.is_empty() {
            types.save_prefix(&mut self.shapes);
        }
    }
}

#[cfg(test)]
thread_local! {
    static LOWERED: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn record_lowering(name: &str) {
    LOWERED.with_borrow_mut(|names| {
        if let Some(names) = names {
            names.push(name.to_owned());
        }
    });
}

#[cfg(test)]
pub(super) fn observe_lowerings<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
    LOWERED.with_borrow_mut(|names| *names = Some(Vec::new()));
    let result = run();
    (
        result,
        LOWERED.with_borrow_mut(|names| names.take().unwrap()),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    use super::observe_lowerings as observe;
    use crate::{CompileOptions, IncrementalCompiler, UnitCompilation, compile_file_units};

    fn llvm(compilation: UnitCompilation) -> Vec<(String, String)> {
        compilation
            .units
            .into_iter()
            .map(|u| (u.name, u.llvm_ir))
            .collect()
    }

    fn compile(compiler: &mut IncrementalCompiler, entry: &Path, root: &Path) -> Vec<String> {
        let options = CompileOptions::default();
        let (retained, ran) = observe(|| compiler.compile_file_units(entry, Some(root), &options));
        let fresh = compile_file_units(entry, Some(root), &options);
        assert_eq!(retained.map(llvm).unwrap(), fresh.map(llvm).unwrap());
        ran
    }

    #[test]
    fn moving_only_the_call_rechecks_availability() {
        let dir = tempdir().unwrap();
        let entry = dir.path().join("main.py");
        let write = |tail: &str| {
            fs::write(
                &entry,
                format!("def read() -> str:\n    return tag\n{tail}"),
            )
            .unwrap();
        };
        let mut compiler = IncrementalCompiler::default();
        let valid = "tag = 'ready'\nprint(read())\n";
        write(valid);
        compile(&mut compiler, &entry, dir.path());
        write("print(read())\ntag = 'ready'\n");
        let error = compiler
            .compile_file_units(&entry, Some(dir.path()), &CompileOptions::default())
            .err()
            .expect("the call precedes the store");
        assert!(error.contains("main.py:3:1"), "{error}");
        assert!(error.contains("may read \"tag\""), "{error}");
        write(valid);
        compile(&mut compiler, &entry, dir.path());
    }

    #[test]
    fn adding_an_import_rejects_its_unsupported_body_after_a_caller_edit() {
        let dir = tempdir().unwrap();
        let entry = dir.path().join("main.py");
        let sockets = dir.path().join("transfers.py");
        fs::write(
            &sockets,
            "import socket\ndef count() -> int:\n    return 1\ndef unused() -> int:\n    return socket.socket().sendfile(0, count=count())\n",
        )
        .unwrap();
        let mut compiler = IncrementalCompiler::default();
        for (import, value, diagnostic) in [
            ("", "True", "expected int, got bool"),
            (
                "import transfers\n",
                "1",
                "socket.sendfile has no fixed native implementation",
            ),
            ("", "True", "expected int, got bool"),
        ] {
            fs::write(
                &entry,
                format!("{import}values: list[int] = [1]\nvalues.append({value})\n"),
            )
            .unwrap();
            let error = compiler.check_file(&entry, Some(dir.path())).unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
        }
    }

    #[test]
    fn handler_class_slots_survive_a_cached_default_edit() {
        let directory = tempdir().unwrap();
        let root = directory.path();
        let entry = root.join("main.py");
        let library = root.join("marker.py");
        let echo = include_str!("../../../../tests/fixtures/socketserver/echo.py");
        fs::write(
            &entry,
            format!("from marker import marker\n{echo}\nprint(marker())\n"),
        )
        .unwrap();
        let default = "def marker(value: int = 1) -> int:\n    return value\n";
        let mut compiler = IncrementalCompiler::default();
        fs::write(&library, default).unwrap();
        compile(&mut compiler, &entry, root);
        fs::write(&library, default.replace("= 1", "= 19")).unwrap();
        compile(&mut compiler, &entry, root);
        compile(&mut compiler, &entry, root);
    }

    #[test]
    fn a_cached_declared_function_keeps_its_real_return_completion() {
        let directory = tempdir().unwrap();
        let root = directory.path();
        let entry = root.join("main.py");
        let source = r#"def multiply(x: int, y: int = 7) -> int: return x * y
print("scalar", multiply(6))
def discard_return(flag: bool) -> list[str]:
    try:
        return ["owned " + str(multiply(6, 7))] if flag else ["other " + str(43)]
    finally:
        raise ValueError("discarded conditional return")


def take(value: int) -> int: return value
try:
    print(take(discard_return(True)))
except ValueError as e:
    print(str(e))
"#;
        fs::write(&entry, source).unwrap();
        let mut compiler = IncrementalCompiler::default();
        compile(&mut compiler, &entry, root);

        let edited_default = source.replace("y: int = 7", "y: int = 8");
        fs::write(&entry, &edited_default).unwrap();
        let ran = compile(&mut compiler, &entry, root);
        assert!(!ran.iter().any(|name| name == "discard_return"), "{ran:?}");

        fs::write(
            &entry,
            edited_default.replace(
                r#"raise ValueError("discarded conditional return")"#,
                "pass",
            ),
        )
        .unwrap();
        let options = CompileOptions::default();
        let diagnostic = compiler
            .compile_file_units(&entry, Some(root), &options)
            .err()
            .unwrap();
        let fresh = compile_file_units(&entry, Some(root), &options)
            .err()
            .unwrap();
        assert_eq!(diagnostic, fresh);
        assert!(
            diagnostic.contains("main.py:12:16: Imre: expected int, got list[str]"),
            "{diagnostic}"
        );

        fs::write(&entry, edited_default).unwrap();
        compile(&mut compiler, &entry, root);
    }

    #[test]
    fn records_only_defaults_consumed_by_the_argument_binder() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let entry = root.join("main.py");
        let library = root.join("library.py");
        fs::write(&entry, "from library import score\ndef omitted() -> int:\n    return score()\ndef explicit() -> int:\n    return score(flag=False, value=7)\ndef positional() -> int:\n    return score(7)\ndef keyword() -> int:\n    return score(flag=False)\nprint(omitted() + explicit() + positional() + keyword())\n").unwrap();
        let base = "def score(value: int = 7, *, flag: bool = False) -> int:\n    return value if flag else 0\n";
        let mut compiler = IncrementalCompiler::default();
        fs::write(&library, base).unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["omitted", "explicit", "positional", "keyword", "score"]
        );
        fs::write(&library, base.replace("7", "70_001")).unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["omitted", "keyword", "score"]
        );
        fs::write(
            &library,
            base.replace("7", "70_001").replace("False", "True"),
        )
        .unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["omitted", "positional", "score"]
        );
        assert_eq!(compile(&mut compiler, &entry, root), ["score"]);
    }

    #[test]
    fn a_starred_operand_tracks_only_the_default_actually_copied() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let entry = root.join("main.py");
        let source = "def combine(a: int = 2, b: int = 7) -> int:\n    return a + b\ndef both(pair: tuple[int, int]) -> int:\n    return combine(*pair)\ndef one(item: tuple[int]) -> int:\n    return combine(*item)\nprint(both((3, 5)) + one((4,)))\n";
        fs::write(&entry, source).unwrap();
        let mut compiler = IncrementalCompiler::default();
        compile(&mut compiler, &entry, root);
        fs::write(&entry, source.replace("= 7", "= 11")).unwrap();
        let ran = compile(&mut compiler, &entry, root);
        assert!(!ran.iter().any(|name| name == "both"), "{ran:?}");
        assert!(ran.iter().any(|name| name == "one"), "{ran:?}");
    }

    #[test]
    fn an_effect_or_binding_edit_lowers_callers_again_and_errors_use_current_ranges() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let entry = root.join("main.py");
        let library = root.join("library.py");
        let caller = "from library import score\ndef wrapper() -> int:\n    return score(7)\ndef outer() -> int:\n    try:\n        return wrapper()\n    except ValueError:\n        return 0\nprint(outer())\n";
        fs::write(&entry, caller).unwrap();
        let base = "def score(value: int = 7) -> int:\n    return value\n";
        fs::write(&library, base).unwrap();
        let mut compiler = IncrementalCompiler::default();
        compile(&mut compiler, &entry, root);
        fs::write(&library, base.replace("= 7", "= 77")).unwrap();
        assert_eq!(compile(&mut compiler, &entry, root), ["score"]);
        fs::write(
            &library,
            base.replace(
                "    return value",
                "    if value == 7:\n        raise ValueError(\"seven\")\n    return value",
            ),
        )
        .unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["wrapper", "outer", "score"]
        );
        fs::write(
            &library,
            format!("{base}\ndef replacement(value: int = 7) -> int:\n    return 2\n"),
        )
        .unwrap();
        fs::write(
            &entry,
            caller.replace(
                "from library import score",
                "from library import replacement as score",
            ),
        )
        .unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["wrapper", "outer", "score", "replacement"]
        );
        fs::write(
            &library,
            format!(
                "{}\n\ndef unused() -> int:\n    return \"bad\"\n",
                base.replace("= 7", "= 123456789")
            ),
        )
        .unwrap();
        let options = CompileOptions::default();
        fs::write(&entry, caller).unwrap();
        let retained = compiler
            .compile_file_units(&entry, Some(root), &options)
            .err()
            .unwrap();
        assert_eq!(
            retained,
            compile_file_units(&entry, Some(root), &options)
                .err()
                .unwrap()
        );
        assert!(retained.contains("library.py:6:"), "{retained}");
        fs::write(&library, base).unwrap();
        assert_eq!(
            compile(&mut compiler, &entry, root),
            ["wrapper", "outer", "score"]
        );
    }

    #[test]
    fn bodies_creating_helpers_or_types_run_again() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let entry = root.join("main.py");
        let source = "from typing import Callable\ndef score(value: int = 7) -> int:\n    return value\ndef apply(f: Callable[[int], int]) -> int:\n    return f(3)\ndef indirect() -> int:\n    return apply(score)\ndef fresh_type() -> int:\n    item: tuple[bool, int] = (True, score(7))\n    return item[1]\ndef helper() -> list[int]:\n    return [score() for _ in range(2)]\nprint(indirect() + fresh_type() + helper()[0])\n";
        fs::write(&entry, source).unwrap();
        let mut compiler = IncrementalCompiler::default();
        compile(&mut compiler, &entry, root);
        fs::write(&entry, source.replace("= 7", "= 77")).unwrap();
        let ran = compile(&mut compiler, &entry, root);
        assert!(!ran.iter().any(|n| n == "indirect"), "{ran:?}");
        assert!(ran.iter().any(|n| n == "helper"), "{ran:?}");
        assert!(ran.iter().any(|n| n == "fresh_type"), "{ran:?}");
        fs::write(
            &entry,
            source.replace(" = 7", "").replace("score()", "score(0)"),
        )
        .unwrap();
        compile(&mut compiler, &entry, root);
        assert!(compiler.callers.revision.is_none() && compiler.callers.bodies.is_empty());
    }

    #[test]
    fn ruff_preserves_the_caller_passing_compute() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let project = root.join("conformance_report");
        fs::create_dir(&project).unwrap();
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/conformance_report");
        for module in ["__init__", "compute", "app", "model", "parse", "render"] {
            let name = format!("{module}.py");
            fs::copy(fixtures.join(&name), project.join(&name)).unwrap();
        }
        let entry = project.join("compute.py");
        let app = project.join("app.py");
        let original = fs::read_to_string(&app).unwrap();
        let mut compiler = IncrementalCompiler::default();
        let initial = compile(&mut compiler, &entry, root);
        assert!(initial.iter().any(|n| n == "main") && initial.iter().any(|n| n == "compute_main"));
        fs::write(
            &app,
            original.replace("compute: bool = False", "compute: bool = True"),
        )
        .unwrap();
        let edited = compile(&mut compiler, &entry, root);
        assert!(edited.iter().any(|n| n == "main"), "{edited:?}");
        assert!(!edited.iter().any(|n| n == "compute_main"), "{edited:?}");
    }
}
