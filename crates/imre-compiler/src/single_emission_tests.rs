use super::*;
use std::cell::Cell;

thread_local! {
    static EMISSIONS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn record_llvm_start() {
    EMISSIONS.set(EMISSIONS.get() + 1);
}

fn assert_source_diagnostic(actual: &str, file: &Path, expected: &str) {
    let (headline, excerpt) = actual.split_once('\n').expect("diagnostic with source");
    assert!(excerpt.contains('^'), "{actual}");
    let path = headline
        .strip_suffix(expected)
        .unwrap_or_else(|| panic!("expected {}{expected}, got {actual}", file.display()));
    assert_eq!(
        Path::new(path).canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
}

fn assert_source_refusal(entry: &Path, file: &Path, expected: &str) {
    let before = EMISSIONS.get();
    let error = check_file(entry, None).unwrap_err();
    assert_source_diagnostic(&error, file, expected);
    assert_eq!(
        compile_file(entry, None, &CompileOptions::default())
            .err()
            .unwrap(),
        error
    );
    assert_eq!(EMISSIONS.get(), before);
}

#[test]
fn eager_builtin_operands_stop_at_a_nonreturning_call() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    let source = "\
def take(value: int) -> int:
    return value

def text():
    return 'wrong'
def earlier() -> str:
    print('first')
    raise SystemExit(13)
print(earlier(), take(text()))
";
    for args in [
        "earlier(), take(text())",
        "1 + int(earlier(), take(text()))",
        "1 + int(earlier(), base=take(text()))",
        "int(earlier(), take(text())), take(text())",
        "len(earlier()), 3",
    ] {
        std::fs::write(&entry, source.replace("earlier(), take(text())", args)).unwrap();
        check_file(&entry, None).unwrap();
        compile_file(&entry, None, &CompileOptions::default()).unwrap();
    }
    for (program, column) in [
        (source.replace("raise SystemExit(13)", "return '10'"), 23),
        (
            source.replace("earlier(), take(text())", "take(text()), earlier()"),
            12,
        ),
    ] {
        std::fs::write(&entry, program).unwrap();
        let error = format!(":9:{column}: Imre: expected int, got str");
        assert_source_refusal(&entry, &entry, &error);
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
    let value = parsed.syntax().body().at(1).as_expr_stmt().unwrap().value();
    let original = value.as_call_expr().unwrap();
    assert_eq!(types.stopped_call_result(original), Some(Type::None));
    assert_eq!(types.scalar_type(value), None);

    // Keep every source offset fixed while changing one token at a time.
    for replacement in ["repr('x', end='')", "emit('x', sep='')"] {
        let source = format!("from builtins import print as emit\n{replacement}\n");
        let rewritten = ruff_python_parser::parse_module(&source).unwrap();
        let forwarded = rewritten
            .suite()
            .at(1)
            .as_expr_stmt()
            .unwrap()
            .value()
            .as_call_expr()
            .unwrap();
        assert_eq!(
            ruff_text_size::Ranged::range(&forwarded),
            ruff_text_size::Ranged::range(&original)
        );
        assert_eq!(types.stopped_call_result(forwarded), None);
    }
}

#[test]
fn textwrap_functions_compile_for_fixed_string_callers() {
    let dir = tempfile::tempdir().unwrap();
    // Compiling textwrap functions must not require a project-local Callable.
    std::fs::write(dir.path().join("typing.py"), "").unwrap();
    let path = dir.path().join("main.py");
    std::fs::write(
        &path,
        "from textwrap import dedent, indent\ndef blank(line: str) -> bool: return line.isspace()\n\
         def normalize(text: str) -> str: return dedent(text)\n\
         print(normalize(indent('x', '  ')), indent(' ', '+', predicate=blank))\n",
    )
    .unwrap();
    compile_file(&path, None, &CompileOptions::default()).unwrap();
}

#[test]
fn an_escaping_bound_method_keeps_its_default_and_fixed_callable() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("capture.py");
    let source = include_str!("../../../tests/fixtures/callables/escaping_bound_method.py");
    for source in [source.to_owned(), source.replace("saved()", "saved(3)")] {
        std::fs::write(&path, source).unwrap();
        compile_file(&path, None, &CompileOptions::default()).unwrap();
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
        let llvm = compile_file(&path, None, &CompileOptions::default())
            .unwrap()
            .llvm_ir;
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
fn bound_callbacks_preserve_parameter_contracts() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("capture.py");
    let source = include_str!("../../../tests/fixtures/callables/stable_bound_callback.py");
    for (invalid, expected) in [
        (
            source.replace("return saved()", "return saved('wrong')"),
            ":18:22: Imre: expected int, got str",
        ),
        (
            format!("{source}status: int = True\n"),
            ":38:15: Imre: expected int, got bool",
        ),
    ] {
        std::fs::write(&path, invalid).unwrap();
        let error = check_file(&path, None).unwrap_err();
        assert_source_diagnostic(&error, &path, expected);
    }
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
        let before = EMISSIONS.get();
        let compilation = compile_file(&path, None, &CompileOptions::default()).unwrap();
        assert_eq!(EMISSIONS.get(), before + 1);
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

#[test]
fn a_file_build_records_the_root_of_its_source_package() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let package = root.join("parcel");
    std::fs::create_dir(&package).unwrap();
    let initializer = package.join("__init__.py");
    std::fs::write(&initializer, "def program(): return 112\n").unwrap();
    let entry = package.join("__main__.py");
    std::fs::write(
        &entry,
        "from parcel import program\nbuffer = [0]\nbuffer.append(program())\nprint(buffer)\n",
    )
    .unwrap();

    let compilation = compile_file(&entry, None, &CompileOptions::default()).unwrap();
    let inputs = compilation.source_inputs;
    assert!(inputs.files.iter().any(|(path, _, _)| path == &initializer));
    assert!(inputs.fresh());
    std::fs::write(root.join("__init__.py"), "").unwrap();
    assert!(!inputs.fresh());
}

#[test]
fn parsed_json_key_preserves_a_later_declared_argument_diagnostic() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    let source = r#"import json

def report(source: str) -> None:
    content = json.loads(source)
    packages = {package["id"]: package for package in content["packages"]}
    print(len(packages))

def take(value: int) -> int:
    return value

def measure() -> int:
    return take('x')

report('{"packages": [{"id": "a"}]}')
print(measure())
"#;
    std::fs::write(&entry, source).unwrap();
    let nested = project.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    for spelling in [&entry, &nested.join("../main.py")] {
        assert_source_refusal(spelling, &entry, ":12:17: Imre: expected int, got str");
    }
}

#[test]
fn a_pickle_reducer_is_rejected_before_emission() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    std::fs::write(
        &entry,
        r#"class Packet:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

    def __reduce__(self):
        return int, (self.value + 1,)

print(Packet(7).value)
"#,
    )
    .unwrap();
    assert_source_refusal(
        &entry,
        &entry,
        ":1:1: Imre: pickle reducers are unsupported on native classes",
    );
}

#[test]
fn interleaved_import_preserves_another_modules_list_contract() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("app.py");
    let scores = project.path().join("scores.py");
    std::fs::write(&entry, "import library\nimport scores\n").unwrap();
    std::fs::write(
        project.path().join("library.py"),
        "print('loaded')\ndef later() -> int:\n    return 2\n",
    )
    .unwrap();
    std::fs::write(
        &scores,
        "def score() -> int:\n    values: list[int] = [1]\n    values.append(True)\n    return values[0]\n",
    )
    .unwrap();
    let expected = ":3:19: Imre: expected int, got bool";
    assert_source_refusal(&entry, &scores, expected);
}

#[test]
fn eager_comprehension_exports_only_guaranteed_assignments() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    for (display, bound) in [
        ("[(alias := value) for _ in [1]]", true),
        ("[False for _ in [1] if (alias := value) is None]", true),
        ("[(alias := value) for _ in []]", false),
        ("[(alias := value) for _ in [1] if False]", false),
    ] {
        let source = format!(
            "def measure():\n    value = [2]\n    {display}\n    print(alias is value)\n\nmeasure()\n"
        );
        std::fs::write(&entry, source).unwrap();
        let result = check_file(&entry, None);
        if bound {
            result.unwrap();
        } else {
            assert_source_diagnostic(
                &result.unwrap_err(),
                &entry,
                ":4:11: Imre: local may be uninitialized on this path",
            );
        }
    }
}

#[test]
fn testing_a_stored_value_can_call_bool_again() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    let scalar = "def choose(a: int) -> int:\n    result: int = 0\n    if (result := (a and (bound := 1))):\n        return bound\n    return 0\n";
    std::fs::write(&entry, scalar).unwrap();
    check_file(&entry, None).unwrap();

    let source = r#"class Flip:
    count: int
    def __init__(self) -> None:
        self.count = 0

    def __bool__(self) -> bool:
        self.count += 1
        print("truth", self.count)
        return self.count > 1

def probe(a: Flip) -> Flip:
    if (result := (a and (bound := a))):
        return bound
    return a

print(probe(Flip()).count)
"#;
    std::fs::write(&entry, source).unwrap();
    assert_source_diagnostic(
        &check_file(&entry, None).unwrap_err(),
        &entry,
        ":13:16: Imre: local may be uninitialized on this path",
    );
}
