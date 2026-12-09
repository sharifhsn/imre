use super::*;
use std::cell::{Cell, RefCell};

pub(crate) enum Phase {
    Prepared(PathBuf, bool),
    Llvm(Option<PathBuf>),
}

thread_local! {
    static PHASES: RefCell<Option<Vec<Phase>>> = const { RefCell::new(None) };
}

pub(crate) fn observe_preparation<T>(run: impl FnOnce() -> T) -> (T, Vec<Phase>) {
    PHASES.set(Some(Vec::new()));
    let result = run();
    (result, PHASES.take().unwrap())
}

pub(crate) fn record_preparation(path: &Path, borrowed: bool) {
    PHASES.with_borrow_mut(|events| {
        if let Some(events) = events {
            events.push(Phase::Prepared(path.to_owned(), borrowed));
        }
    });
}

pub(crate) fn record_llvm_start(path: Option<&Path>) {
    PHASES.with_borrow_mut(|events| {
        if let Some(events) = events {
            events.push(Phase::Llvm(path.map(Path::to_path_buf)));
        }
    });
}

fn assert_source_diagnostic(actual: &str, file: &Path, expected: &str) {
    let path = actual
        .strip_suffix(expected)
        .unwrap_or_else(|| panic!("expected {}{expected}, got {actual}", file.display()));
    assert_eq!(
        Path::new(path).canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
}

fn assert_source_refusal(entry: &Path, file: &Path, expected: &str, builds: &[CompileOptions]) {
    let (diagnostic, events) = observe_preparation(|| check_file(entry, None).unwrap_err());
    assert_source_diagnostic(&diagnostic, file, expected);
    assert!(!events.iter().any(|event| matches!(event, Phase::Llvm(_))));
    for options in builds {
        let (diagnostic, events) =
            observe_preparation(|| compile_file(entry, None, options).err().unwrap());
        assert_source_diagnostic(&diagnostic, file, expected);
        let rejected = file.canonicalize().unwrap();
        assert!(events.iter().all(|event| match event {
            Phase::Llvm(Some(path)) => path.canonicalize().ok().as_ref() != Some(&rejected),
            Phase::Llvm(None) => false,
            Phase::Prepared(..) => true,
        }));
    }
}

#[test]
fn stopped_layout_belongs_to_the_original_call_and_arguments() {
    use crate::ir::Type;

    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    std::fs::write(
        &entry,
        "from builtins import print as emit\nemit('x', end='')\n",
    )
    .unwrap();
    let graph = crate::modules::SourceGraph::load(&entry, None, &[]).unwrap();
    let types = graph.session.operand_types(graph.entry);
    let parsed = types.parsed();
    let value = &parsed.syntax().body[1].as_expr_stmt().unwrap().value;
    let original = value.as_call_expr().unwrap();
    assert_eq!(types.stopped_call_result(original), Some(Type::None));
    assert_eq!(types.scalar_type(value), None);

    let mut forwarded = original.clone();
    forwarded.func.as_name_expr_mut().unwrap().id = "repr".into();
    assert_eq!(types.stopped_call_result(&forwarded), None);
    let mut forwarded = original.clone();
    forwarded.arguments.keywords[0].arg.as_mut().unwrap().id = "sep".into();
    assert_eq!(types.stopped_call_result(&forwarded), None);
}

#[test]
fn textwrap_functions_compile_for_fixed_string_callers() {
    let dir = tempfile::tempdir().unwrap();
    // Loading the bundled textwrap functions must not require a project-local Callable.
    std::fs::write(dir.path().join("typing.py"), "").unwrap();
    let path = dir.path().join("main.py");
    std::fs::write(
        &path,
        "from textwrap import dedent, indent\ndef blank(line: str) -> bool: return line.isspace()\n\
         def normalize(text: str) -> str: return dedent(text)\n\
         print(normalize(indent('x', '  ')), indent(' ', '+', predicate=blank))\n",
    )
    .unwrap();
    let program = compile_file(&path, None, &CompileOptions::default()).unwrap();
    assert!(!program.source_inputs.boxed_imports);
}

#[test]
fn an_escaping_bound_method_keeps_its_default_and_fixed_callable() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("capture.py");
    let source = include_str!("../../../tests/fixtures/callables/escaping_bound_method.py");
    for source in [source.to_owned(), source.replace("saved()", "saved(3)")] {
        std::fs::write(&path, source).unwrap();
        let program = compile_file(&path, None, &CompileOptions::default()).unwrap();
        assert!(!program.source_inputs.boxed_imports);
        assert!(
            !program
                .llvm_ir
                .lines()
                .any(|line| line.starts_with("define ") && line.contains(" @code0("))
        );
    }
}

#[test]
fn an_unused_aggregate_return_does_not_change_a_bound_callback() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("capture.py");
    let source = include_str!("../../../tests/fixtures/callables/escaping_bound_method.py");
    let unused = "\ndef unused() -> tuple[Callable[[], int], Callable[[], int]]:\n    raise ValueError('unused')\n";
    let mut bodies = Vec::new();
    let function_name = regex::Regex::new(r"@fn_[0-9]+").unwrap();
    for source in [source.to_owned(), format!("{source}{unused}")] {
        std::fs::write(&path, source).unwrap();
        let mut output = ProgramOutput::new(CodegenLayout::Whole);
        let mut passes = 0;
        object_fallback(Some(&mut output), ProgramEntry::File(&path, None), &CompileOptions::default(), Default::default(), None, |graph, cache, call_error| {
            passes += 1;
            let checked = checked_lower_with(graph, cache, call_error)?;
            let CheckedProgram::Native(fixed) = &checked else { panic!("callback must stay native"); };
            let mut bound = false;
            ir::walk_expressions(&fixed.ir.0.functions[0].body, &mut |value| {
                bound |= matches!(&value.kind, ir::ExprKind::Callable { receiver: Some(receiver), .. } if matches!(receiver.ty, ir::Type::Callable(_)));
            });
            assert!(bound);
            Ok(checked)
        }).unwrap();
        assert_eq!(passes, 1);
        let llvm = output.compilation.into_whole().llvm_ir;
        let body = llvm
            .split_once("define internal ptr @fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        bodies.push(function_name.replace_all(body, "@fn_ID").into_owned());
    }
    assert_eq!(bodies[0], bodies[1]);
}

#[test]
fn an_escaping_bound_method_preserves_registered_callers() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("capture.py");
    let source = include_str!("../../../tests/fixtures/callables/escaping_bound_method.py")
        .replace("saved()", "saved(3)");
    for caller in [
        "def pair() -> tuple[Callable[[], int], Callable[[], int]]:
    a = outer()
    return a, a
a, b = pair()
print(a is b, a(), b())",
        "def down(n: int) -> int:
    if n == 0:
        return 1
    return down(n - 1)
print(down(2))",
    ] {
        std::fs::write(&path, format!("{source}\n{caller}\n")).unwrap();
        check_file(&path, None).unwrap();
    }
    let mut graph = modules::SourceGraph::load(&path, None, &[]).unwrap();
    graph.registered_startup = true;
    checked_lower(&mut graph).unwrap();
    let source = &graph.modules[graph.entry].source;
    let start = ruff_text_size::TextSize::try_from(source.find("def invoke").unwrap()).unwrap();
    let functions = graph.registered_functions();
    let closure = &functions[&graph.entry][&start];
    assert!(closure.function.body.windows(2).any(|statements| {
        matches!(statements, [ir::Statement::Position(range, _), ir::Statement::Return(value)]
            if &source[*range] == "return saved(3)"
                && value.python_call().is_some_and(|site| &source[site.range] == "saved(3)"))
    }));
}

#[test]
fn bound_wrapper_emits_once_with_its_fixed_callable_layout() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("wrapper.py");
    let wrapper = include_str!("../../../tests/fixtures/callables/bound_methods.py");

    for source in [
        wrapper.to_owned(),
        format!("import sys\n{wrapper}\nprint(sys.version_info.major)\n"),
    ] {
        std::fs::write(&path, source).unwrap();
        let (compilation, phases) =
            observe_preparation(|| compile_file(&path, None, &CompileOptions::default()).unwrap());
        assert_eq!(
            phases
                .iter()
                .filter(|phase| matches!(phase, Phase::Llvm(_)))
                .count(),
            1
        );
        assert!(!compilation.source_inputs.boxed_imports);
        assert!(
            compilation
                .llvm_ir
                .contains("call void @imre_function_set_wrapped(")
        );
        assert!(
            compilation
                .llvm_ir
                .contains("call ptr @imre_function_get_wrapped(")
        );
    }
}

const DORMANT_SOCKET_WORKER: &str = r#"import socket
import threading

import scores

def receive(stream):
    with stream as source:
        print(source.recv(2))

if False:
    reader, writer = socket.socketpair()
    writer.sendall(b"Rx")
    task = threading.Thread(target=receive, args=(reader,))
    task.start()
    task.join()
    writer.close()
scores.measure()
"#;

#[test]
fn pkgutil_resource_selects_a_placed_initializer_and_keeps_checked_functions() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    std::fs::write(
        project.path().join("scores.py"),
        "def score(value: int) -> int:\n    return value\n",
    )
    .unwrap();
    let mut control_frames = Vec::new();
    for prefix in ["", "import pkgutil\n"] {
        std::fs::write(&entry, format!("{prefix}import scores\nscores.score(41)\n")).unwrap();
        let mut graph = modules::SourceGraph::load(&entry, None, &[]).unwrap();
        let CheckedProgram::Native(program) = checked_lower_with(&mut graph, None, None).unwrap()
        else {
            panic!("an unused pkgutil import must not select registered startup");
        };
        let scores = graph
            .modules
            .iter()
            .position(|module| module.name == "scores")
            .unwrap();
        control_frames.push(
            program
                .frame_sources
                .iter()
                .filter(|(slot, _, _)| program.ir.1[*slot] == scores)
                .count(),
        );
        let (functions, initializers) = graph.take_registered_functions();
        assert!(functions.is_empty() && initializers.is_empty());
    }
    assert_eq!(
        control_frames,
        [0, 0],
        "unused import changed score frame retention"
    );
    for (import, call) in [
        (
            "import pkgutil",
            "pkgutil.get_data('observedpkg', 'one.txt')",
        ),
        (
            "from pkgutil import get_data as read",
            "read(resource='one.txt', package='observedpkg')",
        ),
    ] {
        let source = format!("{import}\nimport scores\ndata = {call}\nscores.score(41)\n");
        std::fs::write(&entry, &source).unwrap();
        let mut graph = modules::SourceGraph::load(&entry, None, &[]).unwrap();
        assert!(matches!(
            checked_lower_with(&mut graph, None, None).unwrap(),
            CheckedProgram::Registered(None)
        ));
        let scores = graph
            .modules
            .iter()
            .position(|module| module.name == "scores")
            .unwrap();
        let start = ruff_text_size::TextSize::try_from(
            graph.modules[scores].source.find("def score").unwrap(),
        )
        .unwrap();
        let (functions, initializers) = graph.take_registered_functions();
        let initializer = initializers
            .get(&graph.entry)
            .expect("entry initializer was not placed");
        let site = initializer
            .fixed_sites
            .iter()
            .copied()
            .find(|range| &source[*range] == call)
            .expect("resource call site was not placed");
        assert!(
            initializer
                .fixed_attribute(site)
                .and_then(|attribute| attribute.call_binding())
                .is_some(),
            "resource call has no registered invocation binding"
        );
        let score = functions
            .get(&scores)
            .and_then(|items| items.get(&start))
            .expect("checked score function was not retained");
        assert_eq!(score.function.returns, ir::Type::Int);
        assert!(!score.fixed_sites.is_empty());
    }
}

#[test]
fn reached_pkgutil_iteration_keeps_its_finder_class_participating() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    std::fs::write(&entry, "from pkgutil import iter_modules\nfor info in iter_modules(['.']):\n    print(info.name)\n").unwrap();
    let mut graph = modules::SourceGraph::load(&entry, None, &[]).unwrap();
    let module = graph
        .modules
        .iter()
        .position(|module| module.is_bundled("pkgutil"))
        .unwrap();
    let statement = graph.modules[module].parsed.syntax().body.iter().position(|statement| matches!(statement, ruff_python_ast::Stmt::ClassDef(class) if class.name.as_str() == "FileFinder")).unwrap();
    assert!(graph.entry_may_call()(&modules::DefinitionId {
        module,
        statement
    }));
    checked_lower_with(&mut graph, None, None).unwrap();
}
