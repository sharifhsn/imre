use super::AnalysisCache;
use crate::dynamic::RegisteredSource;
use std::fs;
use tempfile::tempdir;

#[test]
fn closed_file_role_can_contribute_without_emitting_diagnostics() {
    let root = std::path::Path::new("/project");
    let helper = root.join("helper.py");
    let main = root.join("main.py");
    let mut session = super::Session::new(root, &[]).unwrap();
    session
        .add(
            &helper,
            "def take(value: int) -> int:\n    return value\nstatus: int = 'x'\n",
            crate::SourceKind::File,
        )
        .unwrap();
    session
        .add(
            &main,
            "from helper import take\ntake(True)\n",
            crate::SourceKind::File,
        )
        .unwrap();
    session.set_closed_program_rules();
    let sources = [(helper, true, None), (main, true, None)];
    let mut roots = session.closed_file_roots(&sources, None, &[], None);
    roots[0].diagnostic_path = None;
    let error = session.closed_program_errors(&roots, None).unwrap_err();
    assert!(
        error.contains("main.py:2") && error.contains("expected int, got bool"),
        "{error}"
    );
    assert!(!error.contains("invalid-assignment"), "{error}");
}

#[test]
fn unannotated_nonreturning_calls_require_stable_source() {
    // Check fallback directly so native refusals (e.g. decorators) cannot mask
    // a lost argument diagnostic.
    let check = |setup: &str| {
        let root = std::path::Path::new("/project");
        let main = root.join("main.py");
        let helper = root.join("helper.py");
        let mut session = super::Session::new(root, &[]).unwrap();
        session
            .add(
                &helper,
                "value = 1\ndef stop(): raise ValueError()\n",
                crate::SourceKind::File,
            )
            .unwrap();
        let source = format!(
            "def take(a: int, b: int): return 0\ndef ok(): return 1\n{setup}\ntake(boom(), True)\n"
        );
        session
            .add(&main, &source, crate::SourceKind::File)
            .unwrap();
        session.set_closed_program_rules();
        let sources = [(helper, true, None), (main, true, None)];
        let roots = session.closed_file_roots(&sources, None, &[], None);
        session.closed_program_errors(&roots, None)
    };
    for setup in [
        "def boom(x=1): raise ValueError()",
        "def boom() -> int: raise ValueError()\nsaved = boom",
        "def boom(): raise ValueError()\nsaved = boom",
        "from helper import stop as boom",
        "import helper\nhelper.value = 2\nfrom helper import stop as boom\nx = helper.value",
        "from helper import stop\ndef boom(): return stop()",
    ] {
        check(setup).unwrap_or_else(|e| panic!("{setup}: {e}"));
    }
    for setup in [
        "def boom(x=True):\n    if x: return 1\n    raise ValueError()",
        "def boom(): raise ValueError()\nboom = ok",
        "def boom(): raise ValueError()\nglobals()['boom'] = ok",
        "def boom(): raise ValueError()\ndef change(): globals()['boom'] = ok\nchange()",
        "def boom(): raise ValueError()\nok.__globals__['boom'] = ok",
        "import sys\ndef boom(): raise ValueError()\nsys.modules[__name__].boom = ok",
        "def boom(): raise ValueError()\ndef change():\n    global boom\n    boom = ok\nchange()",
        "def replace(f): return ok\n@replace\ndef boom(): raise ValueError()",
        "def boom(x=1): raise ValueError()\nboom.__defaults__ = (2,)",
        "def boom(): raise ValueError()\nsaved = boom\nsaved.__code__ = ok.__code__",
        "def boom(): raise ValueError()\nsetattr(boom, '__code__', ok.__code__)",
        "def boom(): raise ValueError()\ndef patch(f): f.__code__ = ok.__code__\npatch(boom)",
        "import helper\nhelper.stop = ok\nfrom helper import stop as boom",
    ] {
        let error = check(setup).expect_err(setup);
        assert!(
            error.contains(":14: Imre: expected int, got bool"),
            "{setup}: {error}"
        );
    }
}

#[test]
fn fallback_call_archived_thread_keeps_original_argument_diagnostic() {
    let project = tempdir().unwrap();
    let entry = project.path().join("worker_unused.py");
    fs::write(project.path().join("scores.py"), "def take(value: int) -> int:\n    return value\n\ndef measure() -> int:\n    return take('x')\n").unwrap();
    fs::write(&entry, "import socket\nimport threading\n\nimport scores\n\ndef receive(stream):\n    with stream as source:\n        print(source.recv(2))\n\nif False:\n    reader, writer = socket.socketpair()\n    writer.sendall(b\"Rx\")\n    task = threading.Thread(target=receive, args=(reader,))\n    task.start()\n    task.join()\n    writer.close()\nscores.measure()\n").unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("scores.py:5:17: Imre: expected int, got str"),
        "{error}"
    );
}

#[test]
fn registered_stores_follow_declarations_and_container_elements() {
    let project = tempdir().unwrap();
    let check = |source: &str| {
        let module = ("main".into(), project.path().join("main.py"), source.into());
        super::check_registered_project(
            project.path(),
            &[],
            std::iter::once(RegisteredSource::new(&module, true, None)),
            None,
            None,
            None,
            None,
        )
    };
    for body in [
        "class Box:\n    n: int = False",
        "class Box:\n    def __init__(self): self.n: int = False",
        "def local():\n    n: int\n    n = 1 == 1",
        "n: int = 0\ndef change():\n    global n\n    n = True",
        "def outer():\n    n: int = 1\n    def inner():\n        nonlocal n\n        n = False",
        "def optional() -> int | None: return False",
        "n: int = 1\npair = (True, 2)\nn, other = pair",
        "items: list[int] = [1]\nitems = [True]",
        "rows: list[list[int]] = [[1]]\nrows[0][0] = True",
        "def change(items: list[int], i: int): items[i] = False",
        "type Rows = list[tuple[str, int]]\ndef rows() -> Rows: return [('a', True)]",
        "values: dict[str, int] = {'x': False}",
    ] {
        let error = check(body).expect_err(body);
        assert!(error.contains("expected int, got bool"), "{body}: {error}");
    }
    for body in [
        "items: list[int] = [1]\nother = ['a']\nitems = other",
        "def change(n: int): n /= 2",
        "class Box:\n    def __init__(self): self.n: int = 2\nb = Box()\nb.n += 1.5",
    ] {
        let error = check(body).expect_err(body);
        assert!(error.contains("invalid-assignment"), "{body}: {error}");
    }
    check(
        "n: int = 0
def f(x) -> int:
    n = False
    n = 'other'
    return 1
f(1)
f('a')
class A:
    def __init__(self): self.n: int = 1
class B:
    def __init__(self): self.n = 1
b = B()
b.n = True
amount: float = 1.0
amount += 1
items: list[int | bool] = [0, True]
nullable: int | None = None
",
    )
    .unwrap();
}

#[test]
fn explicitly_written_bool_and_int_union_arms_keep_both_contracts() {
    let dir = tempdir().unwrap();
    let entry = dir.path().join("main.py");
    for annotation in ["int | bool", "bool | int", "Union[int, bool]"] {
        fs::write(
            &entry,
            format!("from typing import Union\ndef population(value: {annotation}) -> int:\n    return value.bit_count()\nprint(population(False), population(True), population(2))\n"),
        )
        .unwrap();
        crate::check_file(&entry, None).unwrap_or_else(|e| panic!("{annotation}: {e}"));
    }
    for (annotation, argument, expected) in [
        ("int", "False", "expected int, got bool"),
        ("int | bool", "'bad'", "str"),
    ] {
        fs::write(
            &entry,
            format!("def take(value: {annotation}) -> int: return 0\nprint(take({argument}))\n"),
        )
        .unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn a_dormant_async_method_preserves_an_unrelated_definitions_field_contract() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let scores = project.path().join("scores.py");
    fs::write(
        &main,
        "import scores\nclass Dormant:\n    async def __aiter__(self):\n        yield 1\n",
    )
    .unwrap();
    let item = "class Item:\n    values: list[int]\n    def __init__(self) -> None:\n        self.values = [1]\n";
    for (function, location) in [
        (
            "def store(x: Item) -> None:\n    x.values.append('wrong')\n",
            "scores.py:7:21",
        ),
        (
            "def store(x: Item) -> None:\n    def write() -> None:\n        x.values.append('wrong')\n    write()\n",
            "scores.py:8:25",
        ),
    ] {
        fs::write(&scores, format!("{item}\n{function}")).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(error.contains(location), "{error}");
        assert!(error.contains("expected int, got str"), "{error}");
    }
}

#[test]
fn an_inferred_loop_local_accepts_none_and_its_written_scalar() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let reader = project.path().join("reader.py");
    fs::write(
        &main,
        "from reader import select\nprint(select(['body', '']))\n",
    )
    .unwrap();
    let source = concat!(
        "def select(items: list[str]) -> str:\n",
        "    for item in items:\n",
        "        value = None\n",
        "        if item:\n",
        "            value = item\n",
        "        if value is not None:\n",
        "            return value\n",
        "    return 'empty'\n",
    );
    fs::write(&reader, source).unwrap();
    crate::check_file(&main, None).unwrap();

    fs::write(
        &reader,
        source.replace("value = None", "value: None = None"),
    )
    .unwrap();
    let error = crate::check_file(&main, None).unwrap_err();
    assert!(
        error.contains("reader.py:5:21: Imre: expected None, got str"),
        "{error}"
    );
}

#[test]
fn rebound_imported_cells_keep_their_storage_through_checking() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let storage = project.path().join("storage.py");
    fs::write(&main, "from storage import seen\nprint(seen())\n").unwrap();
    fs::write(
        &storage,
        "from typing import Optional\nclass Console: pass\ncache: Optional[Console] = None\ncache = Console()\ndef seen() -> bool: return cache is cache\n",
    )
    .unwrap();
    let mut graph = crate::modules::SourceGraph::load(&main, Some(project.path()), &[]).unwrap();
    assert!(matches!(
        crate::checked_lower(&mut graph).unwrap(),
        crate::CheckedProgram::Native(_)
    ));

    fs::write(
        &storage,
        "cache = object()\ncache = object()\ndef seen() -> bool: return cache is cache\n",
    )
    .unwrap();
    let error = crate::check_file(&main, None).unwrap_err();
    assert!(
        error.contains("storage.py:1:1: Imre: a rebindable module value requires"),
        "{error}"
    );

    fs::write(project.path().join("left.py"), "value = 1\n").unwrap();
    fs::write(project.path().join("right.py"), "value = 2\n").unwrap();
    fs::write(
        &storage,
        r#"import left
import right

def choose(first: bool):
    return left if first else right

cache = choose(True)

def seen() -> bool:
    global cache
    saved = cache
    cache = choose(False)
    return saved is left and cache is right
"#,
    )
    .unwrap();
    let mut graph = crate::modules::SourceGraph::load(&main, Some(project.path()), &[]).unwrap();
    assert!(matches!(
        crate::checked_lower(&mut graph).unwrap(),
        crate::CheckedProgram::Native(_)
    ));
}

#[test]
fn dormant_import_preserves_the_next_call_diagnostic() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    fs::write(project.path().join("child.py"), "value = 17\n").unwrap();
    fs::write(
        &entry,
        "if False:\n    import child\nprint(__import__('child', bogus=1))\n",
    )
    .unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("main.py:3:7: Imre: keyword arguments"),
        "{error}"
    );
}

#[test]
fn closed_program_keeps_first_party_contracts_across_cached_edits() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    let scores = project.path().join("scores.py");
    fs::write(
        &entry,
        "import scores\nif False: print(t'x')\nprint(scores.measure())\n",
    )
    .unwrap();
    let mut cache = AnalysisCache::default();
    let mut check = || {
        let mut graph = crate::modules::SourceGraph::load(&entry, None, &[]).unwrap();
        let lowered = crate::frontend::lower_with_owners(&mut graph);
        let (skipped, proofs) = graph.diagnostic_scopes();
        let native = lowered.as_ref().err();
        let mut check = |cache| {
            let owner = graph.session.closed_program_session(cache, &graph.inputs)?;
            let roots = owner.closed_file_roots(&graph.modules, skipped.as_deref(), &proofs, None);
            owner.closed_program_errors(&roots, native)
        };
        let result = check(Some(&mut cache));
        let fresh = check(None);
        assert_eq!(result, fresh);
        result
    };
    let source = "def take(value: int) -> int:\n    return value\n\ndef measure() -> int:\n    return take(1)\n";
    fs::write(&scores, source).unwrap();
    check().unwrap();
    fs::write(&scores, source.replace("take(1)", "take('x')")).unwrap();
    let error = check().unwrap_err();
    assert!(error.contains("scores.py:5:17"), "{error}");
    fs::write(&scores, source).unwrap();
    check().unwrap();
}

#[test]
fn an_intrinsic_import_needs_no_typeshed_stub() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    for import in [
        "import _md5 as unused",
        "import _sha3",
        "from _md5 import md5 as unused",
    ] {
        fs::write(&entry, format!("{import}\n")).unwrap();
        crate::check_file(&entry, None).unwrap();
        fs::write(&entry, format!("{import}\ndef f(n: int): pass\nf(True)\n")).unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains("expected int, got bool"), "{error}");
    }
    for import in ["import _md5, missing_peer", "from _md5 import missing_peer"] {
        fs::write(&entry, format!("{import}\n")).unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains("missing_peer"), "{error}");
    }
}

#[test]
fn registered_parameter_changes_recheck_the_unchanged_caller() {
    let project = tempdir().unwrap();
    let root = project.path();
    let entry = root.join("main.py");
    let api = root.join("api.py");
    let caller = "from api import value\n\ndef score() -> int:\n    return value(1)\n";
    let number = "def value(n: int) -> int:\n    return 1\n";
    let text = "def value(n: str) -> int:\n    return 1\n";
    fs::write(&entry, caller).unwrap();
    fs::write(&api, number).unwrap();
    let mut graph = crate::modules::SourceGraph::load(&entry, None, &[]).unwrap();
    crate::checked_lower(&mut graph).unwrap();
    let mut registered = vec![
        ("__main__".into(), entry.clone(), caller.into()),
        ("api".into(), api.clone(), number.into()),
    ];
    let mut cache = AnalysisCache::default();
    let mut verify = |sources: &[_]| {
        super::check_registered_project(
            root,
            &[],
            sources.iter().enumerate().map(|(i, s)| {
                let id = if i == 0 {
                    graph.entry
                } else {
                    graph.python_file("api").unwrap()
                };
                RegisteredSource::new(s, true, Some(id))
            }),
            None,
            Some((&graph, &Default::default(), None)),
            None,
            Some((&mut cache, true)),
        )
    };
    fs::remove_file(entry).unwrap();
    fs::remove_file(&api).unwrap();
    verify(&registered).unwrap();
    registered[1].2 = "def value(n: int) -> str:\n    return 'changed'\n".into();
    let error = verify(&registered).unwrap_err();
    assert!(error.contains("invalid-explicit-return"), "{error}");
    // Same path, stale snapshot digest and the original caller. The provider is
    // internally well typed, so only checking them together finds the error.
    registered[1].2 = text.into();
    let error = verify(&registered).unwrap_err();
    assert!(
        error.contains("main.py:4") && error.contains("invalid-argument-type"),
        "{error}"
    );

    registered[1].2 = number.into();
    verify(&registered).unwrap();
    registered[1].2 = text.into();
    registered[1].1 = root.join("shadow/api.py");
    let shadow_root = root.join("shadow");
    let error = super::check_registered_project(
        root,
        &[shadow_root],
        registered
            .iter()
            .enumerate()
            .map(|(i, s)| RegisteredSource::new(s, i == 0, None)),
        None,
        Some((&graph, &Default::default(), None)),
        None,
        Some((&mut cache, true)),
    )
    .unwrap_err();
    assert!(
        error.contains("main.py:4") && error.contains("invalid-argument-type"),
        "{error}"
    );
}

#[test]
fn new_registration_checks_dormant_bodies_against_registered_declarations() {
    let project = tempdir().unwrap();
    let root = project.path();
    let code = "from api import take\n\ndef unused() -> int:\n    return take('x')\n";
    let mut registrations = [
        (
            "api".into(),
            root.join("api.pyi"),
            "def take(n: int) -> int: ...\n".into(),
        ),
        ("new".into(), root.join("new.py"), code.into()),
    ];
    let error = super::check_registered_project(
        root,
        &[],
        registrations
            .iter()
            .enumerate()
            .map(|(i, s)| RegisteredSource::new(s, i == 1, None)),
        None,
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(
        error.contains("new.py:4") && error.contains("invalid-argument-type"),
        "{error}"
    );
    registrations[0].2 = "def take(n: str) -> int: ...\n".into();
    super::check_registered_project(
        root,
        &[],
        registrations
            .iter()
            .enumerate()
            .map(|(i, s)| RegisteredSource::new(s, i == 1, None)),
        None,
        None,
        None,
        None,
    )
    .unwrap();
}

#[test]
fn registered_python_shadow_provides_the_call_signature() {
    let project = tempdir().unwrap();
    let root = project.path();
    let extension = root.join("providers");
    let mut sources = vec![
        (
            "subprocess".into(),
            extension.join("subprocess.py"),
            "def run(n: int) -> int:\n    return n\n".into(),
        ),
        (
            "main".into(),
            root.join("main.py"),
            "import subprocess\n\ndef dormant() -> None:\n    subprocess.run(1)\n".into(),
        ),
    ];
    let verify = |sources: &[_]| {
        super::check_registered_project(
            root,
            std::slice::from_ref(&extension),
            sources
                .iter()
                .enumerate()
                .map(|(i, s)| RegisteredSource::new(s, i == 1, None)),
            None,
            None,
            None,
            None,
        )
    };
    verify(&sources).unwrap();
    sources[1].2 = "import subprocess\n\ndef dormant() -> None:\n    subprocess.run('x')\n".into();
    let error = verify(&sources).unwrap_err();
    assert!(
        error.contains("main.py:4") && error.contains("invalid-argument-type"),
        "{error}"
    );
}

#[test]
fn resolved_bundled_source_keeps_its_declaration() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    fs::write(&main, "from http import HTTPStatus\n\ndef label(value: HTTPStatus) -> str:\n    return 'ok'\n\nprint(label(HTTPStatus.OK))\n").unwrap();
    crate::check_file(&main, None).unwrap();
}

#[test]
fn registered_sdk_interface_belongs_to_its_original_source() {
    let project = tempdir().unwrap();
    let root = project.path();
    let sdk = std::path::PathBuf::from(crate::dynamic::BUNDLED_SOURCE_ROOT);
    let (path, original) = crate::modules::bundled_runtime_source("http").unwrap();
    let mut sources = [
        ("http".into(), sdk.join(path), original.into()),
        (
            "main".into(),
            root.join("main.py"),
            "from http import HTTPStatus\ndef code() -> int:\n    return HTTPStatus.CREATED\n"
                .into(),
        ),
    ];
    let mut cache = AnalysisCache::default();
    let mut check = |sources: &[_]| {
        super::check_registered_project(
            root,
            std::slice::from_ref(&sdk),
            sources
                .iter()
                .enumerate()
                .map(|(i, source)| RegisteredSource::new(source, i == 1, None)),
            None,
            None,
            None,
            Some((&mut cache, true)),
        )
    };

    check(&sources).unwrap();
    sources[0].2 = "class HTTPStatus:\n    CREATED = (201, 'Created', 'example')\n".into();
    let error = check(&sources).unwrap_err();
    assert!(
        error.contains("invalid-explicit-return") && error.contains("main.py:3"),
        "{error}"
    );
    sources[0].2 = original.into();
    check(&sources).unwrap();
}

#[cfg(unix)]
#[test]
fn retained_native_candidate_registers_its_original_source_owner() {
    use std::os::unix::fs::symlink;
    let project = tempdir().unwrap();
    let root = project.path();
    let entry = root.join("main.py");
    let helper = root.join("helper.py");
    let before = root.join("before.py");
    let after = root.join("after.py");
    let original = "def value() -> int: return 1\n";
    let replacement = "def value() -> str: return 'other'\n";
    fs::write(&before, original).unwrap();
    fs::write(&after, replacement).unwrap();
    symlink(&before, &helper).unwrap();
    let vendor = root.join("vendor");
    let physical = root.join("vendor-A");
    fs::create_dir(&physical).unwrap();
    symlink(&physical, &vendor).unwrap();
    let external = physical.join("external.py");
    fs::write(&external, original).unwrap();
    fs::write(
        &entry,
        "import helper, external\nprint(helper.value(), external.value())\n",
    )
    .unwrap();
    let options = crate::CompileOptions {
        extension_paths: vec![vendor.clone()],
        ..Default::default()
    };
    let load =
        || crate::modules::SourceGraph::load(&entry, None, &options.extension_paths).unwrap();
    let mut graph = load();
    crate::checked_lower(&mut graph).unwrap();
    let helper_id = graph.python_file("helper").unwrap();
    let external_id = graph.python_file("external").unwrap();
    fs::remove_file(&helper).unwrap();
    symlink(&after, &helper).unwrap();
    fs::write(&external, replacement).unwrap();
    assert!(!graph.inputs.fresh());
    let inputs = crate::dynamic::compile(
        (
            crate::ProgramEntry::File(&entry, None),
            None,
            Default::default(),
            Default::default(),
        ),
        &options,
        true,
        Some(crate::dynamic::ObjectOperation::CheckedEntry),
        &mut Some(graph),
        None,
        |_, _, sources| {
            let sources = sources.unwrap();
            for (name, id) in [("helper", helper_id), ("external", external_id)] {
                let donor = sources.winners.iter().find(|s| s.name == name).unwrap();
                assert_eq!(donor.checked_module, Some(id));
                assert_eq!(donor.source, original);
            }
            Ok(())
        },
    )
    .unwrap()
    .unwrap();
    assert!(inputs.files.contains(&(
        vendor.join("external.py"),
        external,
        blake3::hash(original.as_bytes()).to_hex().to_string(),
    )));
    let next = load();
    for name in ["helper", "external"] {
        let id = next.python_file(name).unwrap();
        assert_eq!(next.modules[id].original_source(), replacement);
    }
    let id = next.python_file("helper").unwrap();
    assert_eq!(next.inputs.files[id].1, after);

    let package = root.join("helper");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("__init__.py"), replacement).unwrap();
    let error = crate::dynamic::compile(
        (
            crate::ProgramEntry::File(&entry, None),
            None,
            Default::default(),
            Default::default(),
        ),
        &options,
        true,
        Some(crate::dynamic::ObjectOperation::CheckedEntry),
        &mut Some(next),
        None,
        |_, _, _| panic!("a different import kind reached object admission"),
    )
    .err()
    .unwrap();
    assert!(
        error.contains("package initializer appeared during compilation"),
        "{error}"
    );
}

#[test]
fn a_script_named_runpy_does_not_own_the_imported_sdk_function() {
    let project = tempdir().unwrap();
    let root = project.path();
    let sources = [
        (
            "__main__".into(),
            root.join("runpy.py"),
            "def run_path(path): return path\nrun_path(input())\n".into(),
        ),
        (
            "worker".into(),
            root.join("worker.py"),
            "from runpy import run_path\nimport sys\nrun_path(sys.argv[1])\n".into(),
        ),
    ];
    let error = super::check_registered_project(
        root,
        &[],
        sources.iter().map(|s| RegisteredSource::new(s, true, None)),
        Some(&|_| false),
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(
        error.contains("worker.py:3:10") && error.contains("open executable filename"),
        "{error}"
    );
}

#[test]
fn native_lowering_keeps_the_unregistered_eval_operand_diagnostic() {
    let project = tempdir().unwrap();
    let entry = project.path().join("job.py");
    fs::write(
        &entry,
        "import subprocess\nimport sys\ndef run(command):\n    return subprocess.run(command, capture_output=True, text=True, check=True).stdout\nprint(eval(run(['/usr/bin/printf', '%s', sys.argv[1]])))\n",
    ).unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(error.contains("job.py:5:12"), "{error}");
    assert!(error.contains("builtins.eval"), "{error}");
    assert!(error.contains("select one by name"), "{error}");
}

#[test]
fn dormant_lexical_checks_keep_known_parameters_of_partial_calls() {
    let project = tempdir().unwrap();
    let root = project.path();
    for (parameters, call) in [
        ("n: int, *, label: str", "take('x')"),
        ("n: int, *rest", "take('x', 2)"),
        ("n: int, *rest", "take('x', *())"),
        ("n: int, /, **kw", "take('x', n=2)"),
    ] {
        let source = (
            "scores".to_owned(),
            root.join("scores.py"),
            format!("def take({parameters}): pass\nif False:\n    {call}\n").into(),
        );
        let error = super::check_registered_project(
            root,
            &[],
            [RegisteredSource::new(&source, true, None)],
            None,
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(
            error.contains("scores.py:3:10: Imre: expected int, got str"),
            "{call}: {error}"
        );
    }
}

#[test]
fn initializer_checks_record_the_startup_namespace_lookup() {
    let root = tempdir().unwrap();
    let path = root.path().join("app.py");
    let mut session = super::Session::new(root.path(), &[]).unwrap();
    session
        .add(
            &path,
            "from __main__ import receive\n",
            crate::SourceKind::File,
        )
        .unwrap();
    for runs_as_main in [false, true] {
        let check = session.initializer_call_error((0, &path), runs_as_main, |_| {
            panic!("the startup namespace uses its own resolver")
        });
        assert!(check.read_import_binding);
    }
}

#[test]
fn a_nested_import_resumes_the_checked_caller_only_on_its_normal_edge() {
    let root = tempdir().unwrap();
    let paths = ["app.py", "bridge.py", "leaf.py"].map(|name| root.path().join(name));
    let caller = "from bridge import take\ntake('wrong')\n";
    let bridge = "import leaf\ndef take(value: int): return value\n";
    for (leaf, reached) in [
        ("value = 3\n", true),
        ("import bridge\n", true),
        ("from bridge import take\n", false),
        ("raise SystemExit(19)\n", false),
        ("import bridge\nbridge.take = replacement\n", false),
    ] {
        let mut session = super::Session::new(root.path(), &[]).unwrap();
        for (path, source) in paths.iter().zip([caller, bridge, leaf]) {
            session.add(path, source, crate::SourceKind::File).unwrap();
        }
        let result = session.initializer_call_error((0, &paths[0]), true, |name| match name {
            "bridge" => Some((1, &paths[1])),
            "leaf" => Some((2, &paths[2])),
            _ => None,
        });
        assert_eq!(result.error.is_some(), reached, "{leaf}");
        if let Some(error) = result.error {
            assert!(
                error
                    .to_string()
                    .contains("app.py:2:6: Imre: expected int, got str")
            );
        }
    }
}

#[test]
fn grouped_imports_resume_at_each_alias_and_keep_its_binding() {
    let root = tempdir().unwrap();
    let paths = ["app.py", "leaf.py", "bridge.py"].map(|name| root.path().join(name));
    let caller = "import leaf as first, bridge as second\nsecond.take('wrong')\n";
    let bridge = "import leaf\ndef take(value: int): return value\n";
    for (leaf, reached) in [
        ("def take(value: str): return value\n", true),
        ("raise SystemExit(19)\n", false),
    ] {
        let mut session = super::Session::new(root.path(), &[]).unwrap();
        for (path, source) in paths.iter().zip([caller, leaf, bridge]) {
            session.add(path, source, crate::SourceKind::File).unwrap();
        }
        let result = session.initializer_call_error((0, &paths[0]), true, |name| match name {
            "leaf" => Some((1, &paths[1])),
            "bridge" => Some((2, &paths[2])),
            _ => None,
        });
        assert_eq!(result.error.is_some(), reached);
        if let Some(error) = result.error {
            assert!(
                error
                    .to_string()
                    .contains("app.py:2:13: Imre: expected int, got str")
            );
        }
    }
}

#[test]
fn initializer_calls_use_original_bindings_and_all_arguments() {
    let root = tempdir().unwrap();
    let paths = [
        (root.path().join("main.py"), true),
        (root.path().join("scores.py"), true),
    ];
    let number = "def take(value: int, count=0): return value\n";
    let check = |caller: &str, scores: &str| {
        let mut session = super::Session::new(root.path(), &[]).unwrap();
        for ((path, _), source) in paths.iter().zip([caller, scores]) {
            session.add(path, source, crate::SourceKind::File).unwrap();
        }
        session
            .initializer_call_error((0, &paths[0].0), true, |name| {
                (name == "scores").then_some((1, &paths[1].0))
            })
            .error
            .map(|e| e.to_string())
    };
    let copied = format!("{number}def text(value: str): return value\nsaved = take\ntake = text\n");
    let error = check(&format!("{copied}saved('x')\n"), "").unwrap();
    assert!(
        error.contains("main.py:5:7: Imre: expected int, got str"),
        "{error}"
    );
    assert!(check(&format!("{copied}take('x')\n"), "").is_none());
    let alias = "from scores import take\noriginal = take\nflag = True\n";
    let error = check(&format!("{alias}original(value=flag)\n"), number).unwrap();
    assert!(
        error.contains("main.py:4:16: Imre: expected int, got bool"),
        "{error}"
    );
    assert!(check(&format!("{alias}if False: original(value=flag)\n"), number).is_none());
    let read = "def consume():\n    exec(input('source: '))\n";
    let imported = "from scores import consume\n";
    let error = check(&format!("{imported}consume()\n"), read).unwrap();
    assert!(
        error.contains("scores.py:2:10") && error.contains("builtins.exec"),
        "{error}"
    );
    for caller in [
        "if False: consume()",
        "def ready(): return 7\nconsume.__code__ = ready.__code__\nconsume()",
    ] {
        assert!(
            check(&format!("{imported}{caller}\n"), read).is_none(),
            "{caller}"
        );
    }
    let compiled = "def consume():\n    exec(compile(input(), 'own.py', 'exec'))\n";
    let caller = "import scores\nscores.consume()\n";
    assert!(check(caller, compiled).unwrap().contains("scores.py:2:10"));
    assert!(check("import scores\n", compiled).is_none());
    assert!(check(caller, &format!("__builtins__ = 0\n{compiled}")).is_none());
    let generator = "def rows():\n    yield eval(input())\n";
    let caller = "from scores import rows\nfor value in rows(): pass\n";
    let message = check(caller, generator).unwrap();
    assert!(
        message.contains("scores.py:2:16")
            && message.contains("builtins.eval without a linked body"),
        "{message}"
    );
    let replaced = "import scores\ninstall_hook()\nfor value in scores.rows(): pass\n";
    assert!(check(replaced, generator).is_none());
    let docstring = "'application setup'\nimport scores\nif False:\n    scores.take('x')\n";
    assert!(
        check(docstring, number)
            .unwrap()
            .contains("main.py:4:17: Imre: expected int, got str")
    );
    let caller = "import scores\nif False:\n    scores.take('x')\n";
    assert!(
        check(caller, number)
            .unwrap()
            .contains("main.py:3:17: Imre: expected int, got str")
    );
    let variable = format!("{number}bad = 'x'\nif False:\n    take(bad)\n");
    assert!(
        check("import scores\n", &variable)
            .unwrap()
            .contains("scores.py:4:10: Imre: expected int, got str")
    );
    let imported = "import scores as selected\nbad = 'x'\nif 1 == 2:\n    selected.take(bad)\n";
    let inert = format!("{number}if False:\n    take(3)\n");
    assert!(
        check(imported, &inert)
            .unwrap()
            .contains("main.py:4:19: Imre: expected int, got str")
    );
    for expr in ["receipt = scores.take('x')", "print(scores.take('x'))"] {
        assert!(
            check(&format!("import scores\nif False:\n    {expr}\n"), number).is_some(),
            "{expr}"
        );
    }
    let heading = "import scores\nheading = 'value'\n";
    for call in [
        "print(heading, scores.take('x'))",
        "print(end=scores.take('x'))",
    ] {
        assert!(
            check(&format!("{heading}{call}\n"), number).is_some(),
            "{call}"
        );
        assert!(
            check(&format!("{heading}if False: {call}\n"), number).is_none(),
            "{call}"
        );
    }
    for expr in [
        "missing(scores.take('x'))",
        "print(observe(), scores.take('x'))",
        "print(end=scores.take('x'), *stop())",
        "print(**'not a mapping', end=scores.take('x'))",
    ] {
        assert!(
            check(&format!("import scores\nif False:\n    {expr}\n"), number).is_none(),
            "{expr}"
        );
    }
    assert!(check("install_hook()\nimport scores\n", &variable).is_none());
    assert!(
        check(
            "import scores\n",
            &format!("token = make()\n{number}token = None\ntake('x')\n")
        )
        .is_none()
    );
    for expr in [
        "scores.take('x', later())",
        "scores.take('x', value=7)",
        "scores.take('x', missing=0)",
        "scores.take('x', 0, 1)",
        "scores.take('x', *())",
        "scores.take(7)",
    ] {
        assert!(
            check(&format!("import scores\nif False:\n    {expr}\n"), number).is_none(),
            "{expr}"
        );
    }
    let mixed = "def take(value: int, /, scale: int = 1, *, label: str = '', **more): pass\n";
    let check_mixed = |args| {
        check(
            &format!("import scores\nif False:\n    scores.take({args})\n"),
            mixed,
        )
    };
    let first = check_mixed("1, label=3, scale='later'").unwrap();
    assert!(
        first.contains("main.py:3:26: Imre: expected str, got int"),
        "{first}"
    );
    for args in [
        "'x', value=2", // The extra positional-only name belongs to **more.
        "1, 2, scale='x'",
        "value='x'", // Missing the required positional argument.
        "1, label=3, scale=observe()",
        "'x', **{}",
    ] {
        assert!(check_mixed(args).is_none(), "{args}");
    }
    for prefix in [
        "setattr(scores, key, replacement)",
        "import patcher",
        "observe()",
    ] {
        assert!(
            check(
                &format!("import scores\n{prefix}\nif False:\n    scores.take('x')\n"),
                number
            )
            .is_none(),
            "{prefix}"
        );
    }
}

#[test]
fn a_linked_signature_requires_a_reaching_initializer_call() {
    let project = tempdir().unwrap();
    let root = project.path();
    let check = |main: &str, dependency: &str, declares: bool| {
        let sources = [
            ("job".to_owned(), root.join("job.py"), main.into()),
            ("rules".to_owned(), root.join("rules.py"), dependency.into()),
        ];
        super::check_registered_project(
            root,
            &[],
            sources.iter().enumerate().map(|(index, source)| {
                let mut registered = RegisteredSource::new(source, false, None);
                registered.initial = (index == 0).then_some(crate::dynamic::EntryStart::Immediate);
                registered.main_body = index == 0;
                registered.declares_signatures = index == 0 || declares;
                registered
            }),
            None,
            None,
            None,
            None,
        )
    };
    let read = "from __main__ import take as use\nif False: use('x')\n";
    let take = "def take(n: int): return n\n";
    let main = format!("{take}import rules\n");
    let child = |guard| {
        format!(
            "from __main__ import take\nheading = 'value'\nif {guard}: print(heading, end=take('wrong'))\n"
        )
    };
    let error = check(&main, &child("1 == 1"), true).unwrap_err();
    assert!(error.contains("rules.py:3:36"), "{error}");
    check(&main, &child("1 == 2"), true).unwrap();
    assert!(
        check(&format!("{take}import rules\n"), read, true)
            .unwrap_err()
            .contains("rules.py:2:15")
    );
    check(&format!("import rules\n{take}"), read, true).unwrap();
    check(
        "def __class__(n: int): pass\nfrom __main__ import __class__ as cls\ncls('child')\n",
        "",
        true,
    )
    .unwrap();
    let bad = "def take(n: int): return n\ntake('x')\n";
    let error = check("from rules import take\n", bad, true).unwrap_err();
    assert!(error.contains("rules.py:2:6"), "{error}");
    let from = "from rules import take as apply\nif False: apply('x')\n";
    let plain = "def take(n: int): return n\n";
    assert!(
        check(from, plain, true)
            .unwrap_err()
            .contains("job.py:2:17")
    );
    check(
        from,
        &format!("{plain}def __getattr__(k): return install_hook(k)\n"),
        true,
    )
    .unwrap();
    check("import rules\n", bad, false).unwrap();
    let declared = "class C: pass\ndef bad() -> C:\n    return 42\ndef good() -> C: return C()\n";
    let saved = "from rules import bad as read\nsaved = read\ndef read(): return 0\nsaved()\n";
    let error = check(saved, declared, false).unwrap_err();
    assert!(error.contains("rules.py:3:12"), "{error}");
    check("from rules import good as read\nread()\n", declared, false).unwrap();
    let observed = "import rules\nprint(type(rules.bad()).__name__)\n";
    let error = check(observed, declared, false).unwrap_err();
    assert!(error.contains("rules.py:3:12"), "{error}");
    check(&observed.replace("bad", "good"), declared, false).unwrap();
    check(&observed.replace("type(", "missing("), declared, false).unwrap();

    let caller = "from rules import bad\nbad()\n";
    let child = "class C: pass\ndef step(): raise LookupError()\ndef bad() -> C:\n    step()\n    return 42\n";
    check(caller, child, false).unwrap();
    for normal in ["pass", "raise LookupError(); yield 1"] {
        let error =
            check(caller, &child.replace("raise LookupError()", normal), false).unwrap_err();
        assert!(error.contains("rules.py:5:12"), "{error}");
    }

    check("install_hook()\nimport rules\n", bad, true).unwrap();
    check(
        "import rules\n",
        "def take(n: int, last): return n\ntake('x', raises())\n",
        true,
    )
    .unwrap();
}

#[test]
fn selected_startup_precedes_the_package_and_main_body() {
    let project = tempdir().unwrap();
    let root = project.path();
    let startup = root.join("external/sitecustomize.py");
    let check = |hook: &str, parent: &str, selected: &std::path::Path| {
        let sources = [
            ("sitecustomize".into(), startup.clone(), hook.into()),
            ("pkg".into(), root.join("pkg/__init__.py"), parent.into()),
            (
                "pkg.job".into(),
                root.join("pkg/job.py"),
                "from rules import take as apply\napply('x')\n".into(),
            ),
            (
                "rules".into(),
                root.join("rules.py"),
                "def take(n: int): return n\n".into(),
            ),
        ];
        super::check_registered_project(
            root,
            &[],
            sources.iter().enumerate().map(|(i, source)| {
                let mut registration = RegisteredSource::new(source, false, None);
                registration.declares_signatures = i != 0;
                registration.main_body = i == 2;
                registration.initial =
                    (i == 1).then_some(crate::dynamic::EntryStart::After(selected));
                registration
            }),
            None,
            None,
            None,
            None,
        )
    };
    let error = check("pass\n", "pass\n", &startup).unwrap_err();
    assert!(error.contains("job.py:2:7"), "{error}");
    check("raise SystemExit(19)\n", "pass\n", &startup).unwrap();
    check("pass\n", "raise SystemExit(13)\n", &startup).unwrap();
    check("pass\n", "pass\n", &root.join("other/sitecustomize.py")).unwrap();
}

#[test]
fn registered_program_checks_scalar_locals_across_suspension() {
    let project = tempdir().unwrap();
    let path = project.path().join("main.py");
    let source = "def rows():\n    yield 1\n    score: int = 'wrong'\n    yield score\n";
    let module = ("__main__".to_owned(), path, source.into());
    let error = super::check_registered_project(
        project.path(),
        &[],
        std::iter::once(RegisteredSource::new(&module, true, None)),
        None,
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(
        error.contains("invalid-assignment") && error.contains("main.py:3:18"),
        "{error}"
    );
}

#[test]
fn registered_generators_require_a_linked_source_body() {
    let project = tempdir().unwrap();
    let path = project.path().join("main.py");
    let source = "def rows():\n    yield eval(input())\nfor row in rows(): print(row)\n";
    fs::write(&path, source).unwrap();
    let module = ("__main__".to_owned(), path, source.into());
    let error = super::check_registered_project(
        project.path(),
        &[],
        std::iter::once(RegisteredSource::new(&module, true, None)),
        None,
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(
        error.contains("main.py:2:16") && error.contains("builtins.eval without a linked body"),
        "{error}"
    );
}

#[test]
fn captured_generator_keeps_its_source_requirement_through_a_helper() {
    let project = tempdir().unwrap();
    let provider: crate::dynamic::ModuleSource<'_> = (
        "producer".to_owned(),
        project.path().join("producer.py"),
        "def rows():\n    yield eval(input())\n".into(),
    );
    fs::write(&provider.1, provider.2.as_bytes()).unwrap();
    let check = |tail: &str| {
        let entry: crate::dynamic::ModuleSource<'_> = (
            "__main__".to_owned(),
            project.path().join("main.py"),
            format!(
                "from producer import rows\ndef run():\n    for row in rows(): print(row)\n{tail}\nrun()\n"
            ).into(),
        );
        fs::write(&entry.1, entry.2.as_bytes()).unwrap();
        let mut main = RegisteredSource::new(&entry, true, None);
        main.initial = Some(crate::dynamic::EntryStart::Immediate);
        main.main_body = true;
        super::check_registered_project(
            project.path(),
            &[],
            [main, RegisteredSource::new(&provider, true, None)],
            None,
            None,
            None,
            None,
        )
    };
    let error = check("if False: globals()").unwrap_err();
    assert!(
        error.contains("producer.py:2:16") && error.contains("builtins.eval without a linked body"),
        "{error}"
    );
    check("def safe(): yield 7\nglobals()['rows'] = safe").unwrap();
}

#[test]
fn earlier_unlinked_source_precedes_a_later_initializer_argument() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let check = |body: &str| {
        fs::write(&main, format!("def take(n: int): return n\n{body}\n")).unwrap();
        crate::check_file(&main, None).unwrap_err()
    };
    let first = check("exec(input(), globals())\nprint(take('x'))");
    assert!(
        first.contains("main.py:2:6") && first.contains("without a linked body"),
        "{first}"
    );
    let dormant = check("if False: exec(input(), globals())\nprint(take('x'))");
    assert!(dormant.contains("main.py:3:12"), "{dormant}");
    let rebound = check("def exec(*args): pass\nexec(input(), globals())\nprint(take('x'))");
    assert!(
        rebound.contains("main.py:3:15: Imre: unknown function or unsupported builtin arguments"),
        "{rebound}"
    );
    let input =
        check("def input(): return 'print(99)'\nexec(input(), globals())\nprint(take('x'))");
    assert!(input.contains("main.py:4:12"), "{input}");
    let code = check("def harmless(): pass\nexec(harmless.__code__, globals())\nprint(take('x'))");
    assert!(code.contains("main.py:4:12"), "{code}");
    let before = check("take('x')\nexec(input(), globals())\nprint(take('y'))");
    assert!(
        before.contains("main.py:2:6") && before.contains("expected int"),
        "{before}"
    );
}

#[test]
fn a_resolved_guarded_call_keeps_the_earlier_declaration_diagnostic() {
    let root = tempdir().unwrap();
    for (name, source) in [
        ("main.py", "import child\nimport opcode\n"),
        (
            "child.py",
            "from scalars import take\nheading = 'value'\nif 1 == 1: print(heading, end=take('wrong'))\n",
        ),
        (
            "scalars.py",
            "def declared() -> int: return 'separate'\ndef take(value: int): return value\n",
        ),
    ] {
        fs::write(root.path().join(name), source).unwrap();
    }
    let error = crate::check_file(&root.path().join("main.py"), None).unwrap_err();
    assert!(error.contains("scalars.py:1:31"), "{error}");
}

#[test]
fn the_ordinary_entry_keeps_an_operand_in_the_default_flow_region() {
    let directory = tempdir().unwrap();
    let entry = directory.path().join("app.py");
    fs::write(directory.path().join("observe.py"), "print('observed')\n").unwrap();
    fs::write(
        &entry,
        "import observe\nvalues: list[int] = [3]\nvalues.append(True)\n",
    )
    .unwrap();
    let mut graph = crate::modules::SourceGraph::load(&entry, Some(directory.path()), &[]).unwrap();
    let crate::CheckedProgram::Runtime(report) =
        crate::checked_lower_with(&mut graph, None, None).unwrap()
    else {
        panic!("expected the normal checker operand diagnostic")
    };
    let site = report.entry_operand().unwrap();
    assert!(report.function_site().is_none());
    assert!(
        graph
            .session
            .unconditional_module_operand(site.module, site.statement, site.operand)
    );
    assert!(
        report
            .to_string()
            .contains("app.py:3:15: Imre: expected int, got bool")
    );
}

#[test]
fn an_unavailable_provider_layout_preserves_the_callers_argument_contract() {
    let project = tempdir().unwrap();
    let installed = tempdir().unwrap();
    let package = installed.path().join("provider");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("model.py"), "class Result: pass\n").unwrap();
    // The provider's class is known only through a type-checking import, so no layout
    // is linked for it. A function-local `from .model import Result` in `get` would
    // load the module, as that import does when it runs, and the layout would exist.
    fs::write(
        package.join("__init__.py"),
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from .model import Result\ntype Answer = Result\ndef get() -> Answer:\n    raise NotImplementedError\n",
    )
    .unwrap();
    let entry = project.path().join("app.py");
    let check = |argument: &str| {
        fs::write(
            &entry,
            format!("import provider\ndef take(n: int) -> int: return n\nprint(take({argument}))\nprint(provider.get())\n"),
        )
        .unwrap();
        crate::check_file_with_extensions(&entry, None, &[installed.path().to_owned()]).unwrap_err()
    };
    let error = check("'wrong'");
    assert!(error.contains("app.py:3:12"), "{error}");
    let error = check("1");
    assert!(error.contains("has no linked native layout"), "{error}");
}

#[test]
fn quoted_annotations_use_a_linked_class_reexported_for_type_checking() {
    let project = tempdir().unwrap();
    let root = project.path();
    fs::write(
        root.join("labels.py"),
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from model import Packet as Alias\n",
    )
    .unwrap();
    let main = root.join("main.py");
    fs::write(
        &main,
        "import labels\nfrom model import Packet\nfrom typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from labels import Alias\ndef get() -> 'Alias':\n    return Packet()\ndef keep(value: 'Alias') -> 'Alias':\n    return value\nkeep(get())\n",
    )
    .unwrap();
    for model in ["class Packet: pass\n", "class Packet(ValueError): pass\n"] {
        fs::write(root.join("model.py"), model).unwrap();
        let mut graph = crate::modules::SourceGraph::load(&main, Some(root), &[]).unwrap();
        assert!(matches!(
            crate::checked_lower(&mut graph).unwrap(),
            crate::CheckedProgram::Native(_)
        ));
    }
}

#[test]
fn quoted_method_result_keeps_the_class_scope_binding() {
    use ruff_text_size::Ranged;

    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    fs::write(
        project.path().join("model.py"),
        "class Packet: pass\nclass Other: pass\n",
    )
    .unwrap();
    let source = r#"from model import Packet, Other
from model import Other as Alias
class Factory:
    Alias = Packet
    def get(self) -> "Alias":
        return Packet()
print(Factory().get() is None)
"#;
    fs::write(&main, source).unwrap();
    let mut graph = crate::modules::SourceGraph::load(&main, Some(project.path()), &[]).unwrap();
    let class = graph.modules[graph.entry].parsed.syntax().body[2]
        .as_class_def_stmt()
        .unwrap();
    let get = class.body[1].as_function_def_stmt().unwrap();
    let result = get.returns.as_deref().unwrap();
    assert!(
        graph
            .session
            .annotation_class(graph.entry, result)
            .is_some()
    );

    // Even the same literal at the same offsets inside decoded text has no lexical scope.
    let padding = " ".repeat(usize::from(result.start()) - "list[".len());
    let decoded = format!("list[{padding}\"Alias\"]");
    let parsed = ruff_python_parser::parse_expression(&decoded).unwrap();
    let detached = &parsed.expr().as_subscript_expr().unwrap().slice;
    assert_eq!(detached.range(), result.range());
    assert!(
        graph
            .session
            .annotation_class(graph.entry, detached)
            .is_none()
    );
    crate::checked_lower(&mut graph).unwrap();
    fs::write(&main, source.replace("return Packet()", "return Other()")).unwrap();
    let error = crate::check_file(&main, None).unwrap_err();
    assert!(
        error.contains("main.py:6:16: Imre: expected model.Packet, got model.Other"),
        "{error}"
    );
}

#[test]
fn run_path_can_enter_through_implicit_builtins() {
    let project = tempdir().unwrap();
    let root = project.path();
    let sources = [
        (
            "__main__".into(),
            root.join("app.py"),
            "run_path(input())\n".into(),
        ),
        (
            "__builtins__".into(),
            root.join("__builtins__.pyi"),
            "from runpy import run_path as run_path\n".into(),
        ),
    ];
    let error = super::check_registered_project(
        root,
        &[],
        sources.iter().map(|s| RegisteredSource::new(s, true, None)),
        Some(&|_| false),
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(error.contains("open executable filename"), "{error}");
}

#[test]
fn a_live_any_argument_does_not_prove_a_scalar_layout() {
    use super::ArgumentContract;
    use crate::modules::{DefinitionId, SourceGraph};
    use ruff_python_ast::Stmt;
    use ruff_text_size::Ranged;

    let project = tempdir().unwrap();
    let path = project.path().join("app.py");
    fs::write(
        &path,
        "from typing import Any\ndef take(label: str) -> None: pass\ndef run(value: Any):\n    take(value)\n    take('label')\n    take(1)\n",
    )
    .unwrap();
    let graph = SourceGraph::load(&path, None, &[]).unwrap();
    let types = graph.session.operand_types(graph.entry);
    let parsed = types.parsed();
    let [_, Stmt::FunctionDef(take), Stmt::FunctionDef(run)] = parsed.suite().as_slice() else {
        panic!("expected take and run")
    };
    let target = DefinitionId {
        module: graph.entry,
        statement: 1,
    };
    let annotation = take.parameters.args[0].annotation().unwrap().range();
    let contract = |statement: &Stmt| {
        let call = statement
            .as_expr_stmt()
            .unwrap()
            .value
            .as_call_expr()
            .unwrap();
        types.argument_contract(&call.arguments.args[0], target, 0, annotation)
    };
    assert!(matches!(
        contract(&run.body[0]),
        Some(ArgumentContract::Dynamic)
    ));
    assert!(matches!(
        contract(&run.body[1]),
        Some(ArgumentContract::Checked)
    ));
    assert!(contract(&run.body[2]).is_none());
}

#[test]
fn only_the_builtin_inventory_supplies_a_string_tuple() {
    let source = "from sys import builtin_module_names as names\ndef inventory() -> tuple[str, ...]: return names\nprint(len(inventory()))\n";
    crate::check(source).unwrap();
    assert!(crate::check(&source.replace("tuple[str", "tuple[int")).is_err());
    assert!(crate::check(&source.replace("builtin_module_names", "argv")).is_err());
}
