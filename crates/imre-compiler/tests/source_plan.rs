use imre_compiler::{CompileOptions, check, check_file, compile, compile_file};

#[test]
fn a_runtime_choice_between_typed_callbacks_compiles_from_source_and_file() {
    let source = r#"from typing import Callable
def deliver(n: int, send: Callable[[int], None]) -> None:
    send(n + 1)
def first(value: int) -> None:
    print(value)
def second(value: int) -> None:
    print(value + 2)
deliver(4, first if input() == "1" else second)
"#;
    let options = CompileOptions::default();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("callback.py");
    std::fs::write(&file, source).unwrap();
    check(source).unwrap();
    check_file(&file, None).unwrap();
    compile(source, &options).unwrap();
    compile_file(&file, None, &options).unwrap();

    let invalid = source.replace("deliver(4,", "deliver('x',");
    let diagnostic = ":8:9: Imre: expected int, got str";
    let error = check(&invalid).unwrap_err();
    assert!(error.contains(diagnostic), "{error}");
    assert_eq!(compile(&invalid, &options).unwrap_err(), error);
    std::fs::write(&file, invalid).unwrap();
    let error = check_file(&file, None).unwrap_err();
    assert!(error.contains(diagnostic), "{error}");
}

#[test]
fn a_comprehension_checks_its_conditional_capture_before_the_filter() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("main.py"),
        r#"def accepts(value: int) -> bool:
    return bool(value)
def rows(items: list[int], flag: bool) -> list[str]:
    lookup: dict[int, int] = {item: item for item in items}
    if flag:
        word = "kept"
    return [word for item in items if accepts("bad")]
print(rows([], False))
"#,
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_imre"))
        .current_dir(project.path())
        .args(["check", "main.py"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("expected int, got str"), "{error}");
    assert!(error.contains("main.py:7:47"), "{error}");
}

#[test]
fn eager_filters_use_the_checked_result_of_the_outer_call() {
    let source = r#"
def options() -> list[str]:
    return ["alpha", "beta"]
def text() -> str:
    return "ab"
def choose(prefix: str) -> list[str]:
    return [s for s in options() if s.startswith(prefix)]
def characters(keys: set[str]) -> set[str]:
    return {c for c in text() if c in keys}
"#;
    let llvm = compile(source, &CompileOptions::default()).unwrap();
    for kernel in ["imre_str_list_filter", "imre_filter_character_set"] {
        assert!(llvm.contains(&format!("call ptr @{kernel}(")), "{kernel}");
    }
}

#[test]
fn mixed_inferred_arguments_report_the_conflict_despite_unrelated_imports() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("app.py");
    for imports in ["", "import math\n"] {
        let source = format!("{imports}def show(x): return x\nprint(show(1), show('a'))\n");
        std::fs::write(&file, &source).unwrap();
        let error = check_file(&file, None).expect_err(&source);
        assert!(
            error.contains("app.py:") && error.contains("show"),
            "{error}"
        );
        assert!(error.contains("type") && error.contains("split"), "{error}");
        assert_eq!(
            compile_file(&file, None, &CompileOptions::default())
                .err()
                .unwrap(),
            error
        );
    }
}

#[test]
fn materialized_pipelines_keep_the_callback_parameter_contract() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("pipeline.py");
    for import in ["", "import math\n"] {
        for body in [
            "print(list(map(f, [True])))",
            "alias = f\nprint(list(filter(alias, (True,))))",
            "callbacks = (f,)\nprint(list(map(callbacks[0], [True])))",
            "from typing import Callable\ncb: Callable[[int], int] = f\nprint(list(map(cb, [True])))",
        ] {
            let source = format!("{import}def f(x: int) -> int: return x + 1\n{body}\n");
            check_callback_refusal(&path, &source, "True");
        }
    }
}

#[test]
fn unplaceable_dependencies_cannot_hide_checked_operands() {
    let project = tempfile::tempdir().unwrap();
    let app = project.path().join("main.py");
    std::fs::write(project.path().join("other.py"), "print(bytearray())\n").unwrap();
    let mut compiler = imre_compiler::IncrementalCompiler::default();
    for body in [
        "i: int\nfor i in [True]: print(i)\n",
        "def values() -> dict[str, list[int]]: return {'flag': [True]}\nprint(values())\n",
        "def value(flag) -> int: return True if flag else 1\nprint(value(True))\n",
    ] {
        for prefix in ["", "import math\n", "import other\n"] {
            let source = format!("{prefix}{body}");
            std::fs::write(&app, &source).unwrap();
            for result in [check_file(&app, None), compiler.check_file(&app, None)] {
                let error = result.expect_err(&source);
                assert!(
                    error.contains("expected int, got bool"),
                    "{source}\n{error}"
                );
                assert!(error.contains("main.py:"), "{error}");
            }
        }
    }
}

#[test]
fn source_checks_preserve_the_direct_integer_sign_convention() {
    let project = tempfile::tempdir().unwrap();
    let app = project.path().join("main.py");
    let declaration = "def positive(delta: float) -> bool: return delta > 0\n";
    for prefix in ["", "import math\n"] {
        std::fs::write(
            &app,
            format!("{prefix}{declaration}print(positive(10 ** 400))\n"),
        )
        .unwrap();
        check_file(&app, None).unwrap();
        for call in ["print(positive(True))", "saved = positive\nprint(saved(1))"] {
            std::fs::write(&app, format!("{prefix}{declaration}{call}\n")).unwrap();
            let error = check_file(&app, None).expect_err(call);
            assert!(error.contains("expected float, got"), "{call}\n{error}");
        }
    }
}

/// Require the same operand and position from checking and compilation.
fn check_callback_refusal(path: &std::path::Path, source: &str, operand: &str) {
    std::fs::write(path, source).unwrap();
    let module = path.file_stem().unwrap().to_str().unwrap();
    let (line, column) = source
        .lines()
        .enumerate()
        .find_map(|(i, s)| s.find(operand).map(|j| (i + 1, j + 1)))
        .unwrap();
    let expected = format!("{module}.py:{line}:{column}: Imre: expected int, got bool");
    let error = check_file(path, None).expect_err(source);
    assert!(
        error.lines().next().unwrap().ends_with(&expected),
        "{error}"
    );

    assert_eq!(
        compile_file(path, None, &CompileOptions::default())
            .err()
            .unwrap(),
        error
    );
}

#[test]
fn bound_callbacks_keep_the_written_operand_contract() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("callbacks.py");
    for import in ["", "import math\n"] {
        for (body, operand) in [
            ("print(sorted([True, False], key=key))", "sorted"),
            ("def apply(fn): return fn(True)\nprint(apply(key))", "True"),
            (
                "from functools import partial\ng = partial(key, True)\nprint(g())",
                "True",
            ),
        ] {
            let source = format!("{import}def key(x: int): return x\n{body}\n");
            check_callback_refusal(&path, &source, operand);
        }
    }
    for (body, operand) in [
        (
            "callbacks = (key,)\nprint(sorted((True,), key=callbacks[0]))",
            "sorted",
        ),
        (
            "def call(n, fn): return fn(True)\nprint(call(fn=key, n=1))",
            "True",
        ),
        (
            "def call(fn): return fn(True)\ncb = key\nprint(call(cb))",
            "True",
        ),
        (
            "from functools import partial\ndef add(x: int, y: int): return x + y\ng = partial(add, 1, True)\nh = g\nprint(h())",
            "True",
        ),
    ] {
        let source = format!("import math\ndef key(x: int): return x\n{body}\n");
        check_callback_refusal(&path, &source, operand);
    }
}

#[test]
fn independent_callback_contracts_are_enforced() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("callbacks.py");
    for import in ["", "import math\n"] {
        for body in [
            "from functools import partial\nfrom typing import Callable\na = partial(key, False)\nb: Callable[[], int] = partial(key, True)\nprint(b())",
            "from typing import Callable\ndef run(fn: Callable[[int], int], flag): return fn(True) if flag else fn(0)\nprint(run(key, False))",
            "def pred(x: bool): return x\nkeys = [key]\nkeys[0] = pred\nprint(list(map(key, [True])))",
        ] {
            let source = format!("{import}def key(x: int): return x\n{body}\n");
            check_callback_refusal(&path, &source, "True");
        }
    }
}

#[test]
fn inferred_stores_preserve_fixed_bindings_and_nested_diagnostics() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("app.py");
    for body in [
        "i: int = 1\nfor i in 's': print(i)\n",
        "x: int = 1\npair = ('s', 2)\nx, y = pair\n",
        "x: int = 1\nprint(x := 's')\n",
        "x: int = 1\ndef store():\n    global x\n    x = 's'\nstore()\n",
        "def f(x: int = 1): return x\nprint(f('s'))\n",
        "def f(x: int):\n    x = 's'\n    return x\nprint(f(1))\n",
        "def typed(n: int): return str(n)\nx = 1\nprint(x := typed('s'))\n",
    ] {
        std::fs::write(&file, body).unwrap();
        let error = check_file(&file, None).unwrap_err();
        assert!(error.contains("expected int, got str"), "{error}");
    }
    std::fs::write(
        &file,
        "class A:\n    def f(self):\n        self = 's'\n        return self\nA().f()\n",
    )
    .unwrap();
    let error = check_file(&file, None).unwrap_err();
    assert!(error.contains("expected app.A, got str"), "{error}");
}

#[test]
fn returned_parameter_retains_the_supplied_type_across_imports() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    std::fs::write(
        project.path().join("supplier.py"),
        "def project(first, *, selected): return selected\n",
    )
    .unwrap();
    for prefix in ["", "import math\n"] {
        for (argument, expected) in [
            ("42", None),
            ("True", Some("bool")),
            ("'wrong'", Some("str")),
        ] {
            let program = format!(
                "{prefix}from supplier import project\n\
                 def take(value: int) -> int: return value\n\
                 print(take(project(1, selected={argument})))\n"
            );
            std::fs::write(&entry, &program).unwrap();
            let checked = check_file(&entry, None);
            if let Some(actual) = expected {
                let message = checked.unwrap_err();
                assert!(
                    message.contains(&format!("expected int, got {actual}")),
                    "{message}"
                );
            } else {
                checked.unwrap();
            }
        }
    }
}

#[test]
fn native_import_keeps_reachable_only_exclusions() {
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("entry.py");
    let options = CompileOptions {
        reachable_only: true,
        ..Default::default()
    };
    for prefix in ["", "import math\n", "from math import sqrt\n"] {
        for body in [
            "def dead() -> int: return True\n",
            "def f(x: int): return x\ndef dead(): print(f(True))\n",
        ] {
            for (call, ok) in [("print(7)", true), ("print(dead())", false)] {
                std::fs::write(&entry, format!("{prefix}{body}{call}\n")).unwrap();
                let result = imre_compiler::check_file_with_options(&entry, None, &options);
                assert_eq!(result.is_ok(), ok, "{prefix}{body}{call}: {result:?}");
            }
        }
    }
}
