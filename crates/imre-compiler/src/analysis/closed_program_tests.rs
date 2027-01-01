use std::fs;
use tempfile::tempdir;

#[test]
fn closed_checker_preserves_exact_reachable_return_contracts() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    let original =
        "buffer = [1]\nbuffer.append(97)\nprint(buffer)\ndef f() -> int:\n    return True\nf()\n";
    fs::write(&entry, original).unwrap();
    for error in [
        crate::check_file(&entry, None).unwrap_err(),
        crate::compile_file(&entry, None, &Default::default())
            .err()
            .unwrap(),
    ] {
        assert!(
            error.contains("main.py:5:12: Imre: expected int, got bool"),
            "{error}"
        );
    }

    for (annotation, value, expected) in [
        ("int", "'x'", "expected int, got str"),
        ("int", "True", "expected int, got bool"),
        ("float", "1", "expected float, got int"),
    ] {
        fs::write(
            &entry,
            format!("def f() -> {annotation}:\n    return {value}\nf()\n"),
        )
        .unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    for (annotation, value) in [("int", "42"), ("int | bool", "True"), ("float", "1.0")] {
        fs::write(
            &entry,
            format!("def f() -> {annotation}:\n    return {value}\nf()\n"),
        )
        .unwrap();
        crate::check_file(&entry, None).unwrap();
    }
}

#[test]
fn closed_return_contracts_cover_imports_and_include_untaken_branches() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    let provider = project.path().join("provider.py");
    fs::write(project.path().join("unrelated.py"), "print(1)\n").unwrap();
    fs::write(&entry, "import unrelated\nimport provider\nprovider.f()\n").unwrap();
    fs::write(&provider, "def f() -> int:\n    return True\n").unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("provider.py:2:12: Imre: expected int, got bool"),
        "{error}"
    );

    for (result, expected) in [("True", "bool"), ("'x'", "str")] {
        fs::write(
            &provider,
            format!("def f() -> int:\n    if False:\n        return {result}\n    return 1\n"),
        )
        .unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(
            error.contains(&format!(
                "provider.py:3:16: Imre: expected int, got {expected}"
            )),
            "{error}"
        );
    }
}

#[test]
fn closed_return_waits_for_its_operand() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    for (value, inner_error) in [
        ("True", "expected int, got bool"),
        ("'x'", "expected int, got str"),
    ] {
        fs::write(&entry, format!("def take(value: int) -> bool:\n    return True\ndef f() -> int:\n    return take({value})\nf()\n")).unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains(inner_error), "{error}");
        assert!(
            !error.contains("main.py:4:12: Imre: expected int, got bool"),
            "{error}"
        );
    }
}

#[test]
fn source_arguments_follow_the_selected_callable() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("app.py");
    let api = dir.path().join("api.py");
    let declarations = r#"def take(n: int) -> int: return n
class Box:
    def take(self, n: int) -> int: return n
    @staticmethod
    def static(n: int) -> int: return n
    @classmethod
    def factory(cls, n: int) -> int: return n
"#;
    fs::write(&api, declarations).unwrap();
    let prefix = "import api\nfrom api import Box as B\nb = B()\nf = b.take\n";
    let mut compiler = crate::IncrementalCompiler::default();
    for call in [
        "f(True)",
        "b.take(n=True)",
        "B.take(b, n=True)",
        "m = B.static\nm(True)",
        "m = B.factory\nm(True)",
        "api.take(True)",
        "alias = api.take\nalias(True)",
    ] {
        fs::write(&app, format!("{prefix}{call}\n")).unwrap();
        let error = compiler.check_file(&app, None).expect_err(call);
        assert!(error.contains("expected int, got bool"), "{call}: {error}");
    }
    fs::write(&app, format!("{prefix}b.take(n=7)\n")).unwrap();
    compiler.check_file(&app, None).unwrap();
}

#[test]
fn source_arguments_capture_inherited_methods_at_lookup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("app.py");
    let source = r#"class T:
    def take(self, x: int) -> int: return x + 1
class U(T): pass

obj = U()
saved = obj.take
live = obj.take
print(live(1234), saved(ARG))
"#;
    fs::write(&path, source.replace("ARG", "1")).unwrap();
    crate::check_file(&path, None).unwrap();
    fs::write(&path, source.replace("ARG", "True")).unwrap();
    let error = crate::check_file(&path, None).unwrap_err();
    assert!(
        error.contains("app.py:8:25: Imre: expected int, got bool"),
        "{error}"
    );
    assert!(!error.contains("app.py:8:12:"), "{error}");
}

#[test]
fn bound_calls_check_both_keywords() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("app.py");
    let source = r#"print(1)
class Box:
    def take(self, a: int, b: int): pass
    def stop(self) -> int: raise ValueError()
obj = Box()
f = obj.take
stop = obj.stop
try: f(ARGS)
except ValueError: pass
"#;
    fs::write(&path, source.replace("ARGS", "b=stop(), a=True")).unwrap();
    let error = crate::check_file(&path, None).unwrap_err();
    assert!(
        error.contains("app.py:8:20: Imre: expected int, got bool"),
        "{error}"
    );
    fs::write(&path, source.replace("ARGS", "b=True, a=stop()")).unwrap();
    let error = crate::check_file(&path, None).unwrap_err();
    assert!(
        error.contains("app.py:8:10: Imre: expected int, got bool"),
        "{error}"
    );
}

#[test]
fn source_arguments_check_display_operands_before_contextual_widening() {
    let dir = tempdir().unwrap();
    let entry = dir.path().join("app.py");
    let mut compiler = crate::IncrementalCompiler::default();
    for (annotation, operand) in [
        ("list[int]", "[True]"),
        ("dict[str, list[int]]", "{'v': [1, True]}"),
        ("tuple[bool, int]", "(False, True)"),
        ("set[int]", "{True}"),
    ] {
        fs::write(
            &entry,
            format!("def take(a: {annotation}): pass\nf = take\nf({operand})\n"),
        )
        .unwrap();
        let error = compiler.check_file(&entry, None).expect_err(annotation);
        assert!(
            error.contains("expected int, got bool"),
            "{annotation}: {error}"
        );
    }
    fs::write(
        &entry,
        "def take(a: list[int]): pass\nf = take\nf([1, 2])\n",
    )
    .unwrap();
    compiler.check_file(&entry, None).unwrap();
}

#[test]
fn call_aliases_and_nested_operands() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    fs::write(
        project.path().join("takes.py"),
        "def take(value: int) -> int:\n    return value\n",
    )
    .unwrap();
    fs::write(
        &entry,
        "from takes import take as score\nscore(value=True)\n",
    )
    .unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains(":2:13: Imre: expected int, got bool"),
        "{error}"
    );
    fs::write(&entry, "def inner(x: int) -> bool:\n    return False\ndef outer(x: int):\n    pass\nouter(inner(True))\n").unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains(":5:13: Imre: expected int, got bool"),
        "{error}"
    );
    assert!(!error.contains(":5:7:"), "{error}");
    fs::write(&entry, "def inner(x: int) -> bool:\n    return False\ndef outer(x: bool, y: int):\n    pass\nouter(inner(True))\n").unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("main.py:5:13: Imre: expected int, got bool"),
        "{error}"
    );
}

#[test]
fn unannotated_raise_stops_only_later_argument_checks() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    for prefix in ["", "import math\n"] {
        let source = format!(
            "{prefix}def boom():raise ValueError()\ndef take(a:int,b:int):return 0\ntry:take(boom(),True)\nexcept ValueError:pass\n"
        );
        fs::write(&entry, &source).unwrap();
        crate::check_file(&entry, None).unwrap();
        crate::compile_file(&entry, None, &Default::default()).unwrap();

        fs::write(&entry, source.replace("boom(),True", "True,boom()")).unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(
            error.contains(":10: Imre: expected int, got bool"),
            "{error}"
        );
    }
}

#[test]
fn annotations_constrain_first_party_scalar_stores() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let prefix = "buffer = [1]\nbuffer.append(97)\nprint(buffer)\n";
    let reject = || {
        for error in [
            crate::check_file(&main, None).unwrap_err(),
            crate::compile_file(&main, None, &Default::default())
                .err()
                .unwrap(),
        ] {
            assert!(error.contains("expected int, got bool"), "{error}");
        }
    };
    for store in [
        "status: int = True\n",
        "status: int = 1\nstatus = True\n",
        "def run():\n    status: int = True\nrun()\n",
    ] {
        fs::write(&main, format!("{prefix}{store}")).unwrap();
        reject();
    }
    for store in ["status: int = str(1)\n", "status: int = 1\nstatus = 'x'\n"] {
        fs::write(&main, format!("{prefix}{store}")).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(error.contains("expected int, got str"), "{error}");
    }
    fs::write(project.path().join("unrelated.py"), prefix).unwrap();
    fs::write(project.path().join("bad.py"), "status: int = True\n").unwrap();
    fs::write(&main, "import unrelated\nimport bad\n").unwrap();
    reject();
    for (value, expected) in [
        ("1", "expected float, got int"),
        ("True", "expected float, got bool"),
    ] {
        fs::write(&main, format!("{prefix}status: float = {value}\n")).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    fs::write(&main, format!("{prefix}status: int = 1\n")).unwrap();
    crate::check_file(&main, None).unwrap();
}

#[test]
fn source_stores_and_results_preserve_declared_types() {
    let project = tempdir().unwrap();
    let root = project.path();
    let entry = root.join("main.py");
    let helper = "class Box:\n    def __init__(self): self.value: int = 2\ndef flag() -> bool: return True\n";
    fs::write(root.join("helper.py"), helper).unwrap();
    fs::write(root.join("peer.py"), "print(1)\n").unwrap();
    for (body, expected) in [
        ("box = Box()\nbox.value = flag()", "expected int, got bool"),
        (
            "def result() -> int:\n    value = flag()\n    return value\nresult()",
            "expected int, got bool",
        ),
        ("value: int = 2\nvalue += 1.5", "float"),
    ] {
        for import in ["", "import math\n", "import peer\n"] {
            fs::write(
                &entry,
                format!("{import}from helper import Box, flag\n{body}\n"),
            )
            .unwrap();
            let error = crate::compile_file(&entry, None, &Default::default())
                .err()
                .unwrap_or_else(|| panic!("accepted {import}{body}"));
            assert!(
                error.contains("main.py:") && error.contains(expected),
                "{error}"
            );
        }
    }
    // Neither file contributes a function or class to the selected graph.
    fs::write(root.join("helper.py"), "count: int = 1\n").unwrap();
    for prefix in ["", "import peer\n", "import math\n"] {
        let body = format!("{prefix}import helper\nhelper.count = True\n");
        fs::write(&entry, &body).unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains("expected int, got bool"), "{error}");
        fs::write(
            &entry,
            body.replace("helper.count = True", "print(helper.count)"),
        )
        .unwrap();
        crate::check_file(&entry, None).unwrap();
    }
}

#[test]
fn evaluated_scalar_aliases_keep_exact_arms_without_widening_plain_annotations() {
    let dir = tempdir().unwrap();
    let entry = dir.path().join("main.py");
    for value in ["int | float", "Union[float, int]", "Union[int, float]"] {
        for annotation in ["Reading", "'Reading'"] {
            fs::write(&entry, format!("from typing import Union\nReading = {value}\ndef show(x: {annotation}) -> None:\n    print(x)\nshow(1 << 100)\nshow(0.5)\n")).unwrap();
            crate::check_file(&entry, None).unwrap_or_else(|e| panic!("{value}: {e}"));
        }
    }
    for (alias, annotation) in [("", "float"), ("Reading = float\n", "Reading")] {
        fs::write(
            &entry,
            format!("{alias}def show(x: {annotation}) -> None:\n    print(x)\nshow(3)\n"),
        )
        .unwrap();
        let error = crate::check_file(&entry, None).unwrap_err();
        assert!(error.contains("expected float, got int"), "{error}");
    }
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
fn module_qualified_class_value_uses_its_python_binding() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    fs::write(
        project.path().join("scores.py"),
        "class Item:\n    value: int\n    def __init__(self) -> None:\n        self.value = 0\n",
    )
    .unwrap();
    fs::write(
        &main,
        "import scores\ninstance = scores.Item()\ninstance.value = 2\n",
    )
    .unwrap();
    crate::check_file(&main, None).unwrap();

    fs::write(&main, "import scores\nprint(scores.Item().missing)\n").unwrap();
    let error = crate::check_file(&main, None).unwrap_err();
    assert!(
        error.contains("main.py:2:7: Imre: unknown field"),
        "{error}"
    );
}

#[test]
fn a_dormant_async_method_preserves_an_unrelated_definitions_field_contract() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    let scores = project.path().join("scores.py");
    fs::write(
        &main,
        "import scores\nclass Dormant:\n    async def result(self) -> int:\n        return 1\n",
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
    crate::checked_lower(&mut graph).unwrap();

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
    crate::checked_lower(&mut graph).unwrap();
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
fn an_intrinsic_import_needs_no_typeshed_stub() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    for import in [
        "import _md5 as unused",
        "import _sha3",
        "from hashlib import sha256 as unused",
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
fn native_storage_does_not_prove_a_new_type_contract() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    for prefix in ["", "import math\n"] {
        for (body, rule) in [
            ("def f(n: UserId): return n\nf(1)", "invalid-argument-type"),
            (
                "def f() -> UserId: return 1\nf()",
                "invalid-explicit-return",
            ),
            ("n: UserId = 1", "invalid-assignment"),
        ] {
            let source = format!(
                "{prefix}from typing import NewType\nUserId = NewType('UserId', int)\n{body}\n"
            );
            fs::write(&entry, source).unwrap();
            let error = crate::check_file(&entry, None).unwrap_err();
            assert!(error.contains(rule), "{error}");
        }
    }
}

#[test]
fn a_cold_call_checks_the_imported_functions_required_arguments() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    fs::write(
        project.path().join("scores.py"),
        "def take(value: int) -> int: return value\n",
    )
    .unwrap();
    for (imports, operation) in [
        ("", "print(1)"),
        (
            "from fractions import Fraction\n",
            "print(Fraction(1, 2) < 1)",
        ),
    ] {
        fs::write(
            &entry,
            format!("from scores import take\n{imports}def unused(): return take()\n{operation}\n"),
        )
        .unwrap();
        let error = crate::compile_file_with_layout(
            &entry,
            None,
            &crate::CompileOptions::default(),
            crate::CodegenLayout::Whole,
        )
        .err()
        .expect("the written call omits value");
        assert!(
            error.contains("missing required argument") && error.contains("value"),
            "{error}"
        );
    }
}

#[test]
fn a_dormant_module_call_keeps_its_required_imported_argument() {
    let project = tempdir().unwrap();
    let entry = project.path().join("main.py");
    let scores = project.path().join("scores.py");
    let provider = project.path().join("provider.py");
    fs::write(&provider, "def take(n: int) -> int:\n    return n\n").unwrap();
    fs::write(&scores, "import provider\nif False:\n    provider.take()\n").unwrap();
    let mut compiler = crate::IncrementalCompiler::default();
    for neighbor in ["", "def f(): return 1\n"] {
        fs::write(&entry, format!("import scores\n{neighbor}print(42)\n")).unwrap();
        let error = compiler.check_file(&entry, None).unwrap_err();
        assert_eq!(
            error.lines().next().unwrap(),
            format!(
                "{}:3:5: Imre: missing required argument \"n\"",
                scores.canonicalize().unwrap().display()
            )
        );
    }
    fs::write(provider, "def take(n: int = 37) -> int:\n    return n\n").unwrap();
    let prior = project.path().join("prior.py");
    fs::write(&prior, "def wrong() -> int:\n    return 'wrong'\n").unwrap();
    let main = fs::read_to_string(&entry).unwrap();
    fs::write(&entry, format!("import prior\n{main}")).unwrap();
    let error = compiler.check_file(&entry, None).unwrap_err();
    assert!(error.contains("prior.py:2:12"), "{error}");
    fs::write(prior, "def wrong() -> int:\n    return 0\n").unwrap();
    compiler.check_file(&entry, None).unwrap();
}

#[test]
fn native_lowering_locates_the_eval_call() {
    let project = tempdir().unwrap();
    let entry = project.path().join("job.py");
    fs::write(
        &entry,
        "import subprocess\nimport sys\ndef run(command):\n    return subprocess.run(command, capture_output=True, text=True, check=True).stdout\nprint(eval(run(['/usr/bin/printf', '%s', sys.argv[1]])))\n",
    ).unwrap();
    let error = crate::check_file(&entry, None).unwrap_err();
    assert!(error.contains("job.py:5:7"), "{error}");
    assert!(error.contains("builtins.eval"), "{error}");
    assert!(error.contains("select one by name"), "{error}");
}

#[test]
fn exec_is_rejected_at_the_call_even_in_a_cold_branch() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    for (source, at) in [
        ("exec(input(), globals())\n", "1:1"),
        ("if False: exec(input())\n", "1:11"),
        ("def input(): return 'print(99)'\nexec(input())\n", "2:1"),
    ] {
        fs::write(&main, source).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(
            error.contains(&format!("main.py:{at}: Imre: builtins.exec")),
            "{error}"
        );
    }
    fs::write(&main, "def exec(n: int) -> int: return n\nprint(exec(1))\n").unwrap();
    crate::check_file(&main, None).unwrap();
}

#[test]
fn a_resolved_guarded_call_keeps_the_earlier_declaration_diagnostic() {
    let root = tempdir().unwrap();
    for (name, source) in [
        ("main.py", "import child\nimport math\n"),
        (
            "child.py",
            "from scalars import take\nheading = 'value'\nif 1 == 1: print(heading, sep=take('wrong'))\n",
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
fn an_unavailable_provider_layout_preserves_the_callers_argument_contract() {
    let project = tempdir().unwrap();
    let installed = tempdir().unwrap();
    let package = installed.path().join("provider");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("model.py"), "class Result: pass\n").unwrap();
    fs::write(
        package.join("__init__.py"),
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from .model import Result\ntype Answer = Result\ndef get() -> Answer:\n    from .model import Result\n    return Result()\n",
    )
    .unwrap();
    let entry = project.path().join("app.py");
    let check = |argument: &str| {
        fs::write(
            &entry,
            format!("import provider\ndef take(n: int) -> int: return n\nprint(take({argument}))\nprint(provider.get())\n"),
        )
        .unwrap();
        crate::check_file_with_extensions(&entry, None, &[installed.path().to_owned()])
    };
    // A real local import supplies storage even when the type-only
    // re-export does not. It must not mask the unrelated argument error.
    let error = check("'wrong'").unwrap_err();
    assert!(error.contains("app.py:3:12"), "{error}");
    check("1").unwrap();

    fs::write(
        package.join("__init__.py"),
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from .model import Result\ntype Answer = Result\ndef get() -> Answer:\n    raise LookupError('unavailable')\n",
    ).unwrap();
    let error = check("'wrong'").unwrap_err();
    assert!(error.contains("app.py:3:12"), "{error}");
    let error = check("1").unwrap_err();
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
        crate::checked_lower(&mut graph).unwrap();
    }
}

#[test]
fn an_eager_union_resolves_class_literals_in_a_graph_with_declarations() {
    let project = tempdir().unwrap();
    let root = project.path();
    let app = root.join("app.py");
    fs::write(root.join("labels.py"), "class Marker: pass\n").unwrap();
    fs::write(
        root.join("model.py"),
        "class Packet:\n    def __init__(self, name: str): self.name = name\n",
    )
    .unwrap();
    let source = "from typing import TYPE_CHECKING\n\
                  from model import Packet\n\
                  if TYPE_CHECKING:\n    from labels import Marker\n\
                  Key = Packet | str\n\
                  Count = int | float\n\
                  def name(x: Key) -> str:\n    if isinstance(x, str): return x\n    return x.name\n\
                  def emit(n: Count): print(n)\n\
                  print(name(Packet('one')), name('two'))\nemit(3)\nemit(0.25)\n";
    fs::write(&app, source).unwrap();
    crate::check_file(&app, Some(root)).unwrap();
    crate::compile_file(&app, Some(root), &Default::default()).unwrap();
    fs::write(&app, source.replace("name('two')", "name(42)")).unwrap();
    let error = crate::check_file(&app, Some(root)).unwrap_err();
    assert!(
        error.contains("expected str | model.Packet, got int"),
        "{error}"
    );
}

#[test]
fn a_guarded_builtin_alias_uses_the_selected_stub() {
    let project = tempdir().unwrap();
    let root = project.path();
    let app = root.join("app.py");
    let stub = root.join("labels.pyi");
    fs::write(root.join("labels.py"), "Result = int\n").unwrap();
    fs::write(
        &app,
        "from typing import TYPE_CHECKING\n\
         if TYPE_CHECKING:\n    from labels import Result as int\n\
         def sample() -> int:\n    raise KeyError(4)\n    return 41\n\
         def first(items: list[int]): return items[0]\n",
    )
    .unwrap();
    fs::write(&stub, "Result = int\n").unwrap();
    crate::check_file(&app, Some(root)).unwrap();
    fs::write(&stub, "Result = str\n").unwrap();
    let error = crate::check_file(&app, Some(root)).unwrap_err();
    assert!(
        error.contains("app.py:6:12: Imre: expected str, got int"),
        "{error}"
    );
}

#[test]
fn a_written_guarded_alias_requires_an_exported_member() {
    let project = tempdir().unwrap();
    let root = project.path();
    let app = root.join("app.py");
    let stub = root.join("labels.pyi");
    fs::write(root.join("model.py"), "class Packet: pass\n").unwrap();
    fs::write(
        root.join("labels.py"),
        "raise AssertionError('guarded provider ran')\n",
    )
    .unwrap();
    fs::write(&stub, "from model import Packet as Result\n").unwrap();
    fs::write(
        &app,
        r#"from model import Packet
from typing import TYPE_CHECKING
if TYPE_CHECKING:
    from labels import Result as int
def sample(value: int) -> int:
    return value
sample(Packet())
"#,
    )
    .unwrap();
    for error in [
        crate::check_file(&app, Some(root)).unwrap_err(),
        crate::compile_file(&app, Some(root), &Default::default())
            .err()
            .unwrap(),
    ] {
        assert!(
            error.contains("app.py:4:24")
                && error.contains("Module `labels` has no member `Result`"),
            "{error}"
        );
    }
    fs::write(
        &stub,
        "from model import Packet as Result\n__all__ = ['Result']\n",
    )
    .unwrap();
    crate::check_file(&app, Some(root)).unwrap();
}

#[test]
fn a_guarded_reexport_resolves_to_its_linked_class_without_running_the_module() {
    let project = tempdir().unwrap();
    let root = project.path();
    let package = root.join("pkg");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("__init__.py"), "").unwrap();
    fs::write(package.join("model.py"), "class Packet: pass\n").unwrap();
    fs::write(package.join("other.py"), "class Packet: pass\n").unwrap();
    fs::write(
        package.join("labels.py"),
        "from .model import Packet\nprint('guarded initializer')\n",
    )
    .unwrap();
    let entry = root.join("main.py");
    let source = "from pkg.model import Packet\nfrom pkg.other import Packet as Other\nfrom typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from pkg.labels import Packet as Alias\ndef get() -> 'Alias':\n    return Packet()\nget()\n";
    fs::write(&entry, source).unwrap();
    let mut graph = crate::modules::SourceGraph::load(&entry, Some(root), &[]).unwrap();
    assert!(
        graph
            .modules
            .iter()
            .all(|module| module.name != "pkg.labels")
    );
    crate::checked_lower(&mut graph).unwrap();
    let returning_other = source.replace("return Packet()", "return Other()");
    fs::write(&entry, &returning_other).unwrap();
    let error = crate::check_file(&entry, Some(root)).unwrap_err();
    assert!(
        error.contains("7:12: Imre: expected pkg.model.Packet, got pkg.other.Packet"),
        "{error}"
    );

    let stub = package.join("labels.pyi");
    fs::write(&stub, "from .other import Packet as Packet\n").unwrap();
    fs::write(&entry, &returning_other).unwrap();
    let mut graph = crate::modules::SourceGraph::load(&entry, Some(root), &[]).unwrap();
    let (inputs, paths) = graph.disk_inputs(None);
    assert!(paths.contains(&stub.canonicalize().unwrap()));
    assert!(inputs.fresh());
    crate::check_file(&entry, Some(root)).unwrap();
    crate::compile_file(&entry, Some(root), &Default::default()).unwrap();
    fs::write(&stub, "from .model import Packet as Packet\n").unwrap();
    assert!(!inputs.fresh());
    let error = crate::check_file(&entry, Some(root)).unwrap_err();
    assert!(
        error.contains("7:12: Imre: expected pkg.model.Packet, got pkg.other.Packet"),
        "{error}"
    );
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
    let class = graph.modules[graph.entry]
        .parsed
        .syntax()
        .body()
        .at(2)
        .as_class_def_stmt()
        .unwrap();
    let get = class.body().at(1).as_function_def_stmt().unwrap();
    let result = get.returns().unwrap();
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
    let detached = parsed.expr().as_subscript_expr().unwrap().slice();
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
fn python_instances_keep_their_declared_class_in_fields_and_containers() {
    let project = tempdir().unwrap();
    let main = project.path().join("main.py");
    fs::write(
        project.path().join("model.py"),
        "class Item:
    value: int
    def __init__(self, value: int) -> None: self.value = value
class Other:
    value: int
    def __init__(self, value: int) -> None: self.value = value
class Box:
    item: Item
    maybe: Item | None
    def __init__(self) -> None:
        self.item = Item(0)
        self.maybe = None
    @property
    def current(self) -> list[Item]:
        return [self.item]
    @current.setter
    def current(self, replacement: Item) -> None:
        self.item = replacement
    def read(self) -> Item:
        return self.item
    def write(self, replacement: Item) -> None:
        self.item = replacement
    from_functions = property(read, write)
",
    )
    .unwrap();
    let imports = "from model import Box, Item, Other\n";
    for body in [
        "box = Box()\nbox.item = Other(1)",
        "box = Box()\nbox.from_functions = Other(1)",
        "box = Box()\nbox.current = Other(1)",
        "box = Box()\nbox.current.append(Other(1))",
        "values: list[Item] = [Item(0)]\nvalues.append(Other(1))",
        "values: list[Item] = [Item(0)]\nvalues[0] = Other(1)",
    ] {
        fs::write(&main, format!("{imports}{body}\n")).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(error.contains("Item") && error.contains("Other"), "{error}");
    }
    fs::write(
        &main,
        format!("{imports}box = Box()\nbox.item = Item(1)\nbox.current = Item(1)\nbox.from_functions = Item(2)\nbox.current.append(Item(2))\nbox.maybe = Item(1)\nitem = box.maybe\nif item is not None: item.value = 2\nvalues: list[Item] = [Item(0)]\nvalues.append(Item(2))\n"),
    )
    .unwrap();
    crate::check_file(&main, None).unwrap();
}

#[test]
fn only_the_builtin_inventory_supplies_a_string_tuple() {
    let source = "from sys import builtin_module_names as names\ndef inventory() -> tuple[str, ...]: return names\nprint(len(inventory()))\n";
    crate::check(source).unwrap();
    assert!(crate::check(&source.replace("tuple[str", "tuple[int")).is_err());
    assert!(crate::check(&source.replace("builtin_module_names", "argv")).is_err());
}
