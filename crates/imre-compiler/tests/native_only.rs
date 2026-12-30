//! Check, LLVM generation and incremental builds must agree on admission.
use imre_compiler::{CodegenLayout, CompileOptions, IncrementalCompiler};

const FIXED: &str = "\
from math import sqrt

def inc(n: int) -> int:
    if n < 0:
        return int(sqrt(-n))
    return n + 1
";
const COLD: &str = "\
def inc(n: int) -> int:
    if n < 0:
        return eval(input())
    return n + 1
";

const LAYOUTS: [CodegenLayout; 4] = [
    CodegenLayout::Whole,
    CodegenLayout::Split,
    CodegenLayout::SplitWithWhole,
    CodegenLayout::ThinLto,
];

fn assert_fixed<'a>(modules: impl IntoIterator<Item = &'a str>) {
    let mut found_entry = false;
    for ir in modules {
        found_entry |= ir.contains("call void @imre_typed_start(");
        for symbol in ["@imre_dyn_", "@imre_boxed_"] {
            assert!(!ir.contains(symbol), "unexpected dependency on {symbol}");
        }
    }
    assert!(found_entry);
}

#[test]
fn source_admission_covers_untaken_branches() {
    let options = CompileOptions::default();
    let source = format!("{FIXED}\nprint(inc(41))\n");
    imre_compiler::check(&source).unwrap();
    let ir = imre_compiler::compile(&source, &options).unwrap();
    assert_fixed([ir.as_str()]);

    let source = format!("{COLD}\nprint(inc(41))\n");
    let error = imre_compiler::check(&source).unwrap_err();
    assert!(error.contains(":3:") && error.contains("eval"), "{error}");
    assert_eq!(
        imre_compiler::compile(&source, &options).unwrap_err(),
        error
    );
}

#[test]
fn changing_only_a_dependency_invalidates_admission_in_every_layout() {
    let temp = tempfile::tempdir().unwrap();
    let entry = temp.path().join("entry.py");
    let helper = temp.path().join("helper.py");
    std::fs::write(&entry, "from helper import inc\nprint(inc(41))\n").unwrap();
    let options = CompileOptions::default();
    let mut compiler = IncrementalCompiler::default();

    std::fs::write(&helper, FIXED).unwrap();
    compiler.check_file(&entry, None).unwrap();
    compiler.compile_file_units(&entry, None, &options).unwrap();
    for layout in LAYOUTS {
        let (units, whole) =
            imre_compiler::compile_file_with_layout(&entry, None, &options, layout).unwrap();
        assert_fixed(units.units.iter().map(|unit| unit.llvm_ir.as_str()));
        if let Some(ir) = whole {
            assert_fixed([ir.as_str()]);
        }
    }

    std::fs::write(&helper, COLD).unwrap();
    let error = imre_compiler::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("helper.py:3:16:") && error.contains("eval"),
        "{error}"
    );
    assert_eq!(compiler.check_file(&entry, None).unwrap_err(), error);
    for layout in LAYOUTS {
        let result = imre_compiler::compile_file_with_layout(&entry, None, &options, layout);
        assert_eq!(result.err().unwrap(), error);
    }
    assert_eq!(
        compiler
            .compile_file_units(&entry, None, &options)
            .err()
            .unwrap(),
        error
    );

    std::fs::write(&helper, FIXED).unwrap();
    compiler.check_file(&entry, None).unwrap();
    compiler.compile_file_units(&entry, None, &options).unwrap();
}

#[test]
fn third_party_names_require_real_source() {
    let project = tempfile::tempdir().unwrap();
    let site = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.py");
    let options = CompileOptions {
        extension_paths: vec![site.path().to_owned()],
        reachable_only: true,
        ..CompileOptions::default()
    };
    for (module, name) in [
        ("tomli", "loads"),
        ("tomli_w", "dumps"),
        ("unidiff", "PatchSet"),
    ] {
        std::fs::write(&entry, format!("from {module} import {name}\n")).unwrap();
        let error = imre_compiler::check_file_with_options(&entry, None, &options).unwrap_err();
        assert!(error.contains(module), "{error}");

        std::fs::write(
            site.path().join(format!("{module}.py")),
            format!("def {name}(x: int) -> int: return x + 1\n"),
        )
        .unwrap();
        std::fs::write(
            &entry,
            format!("from {module} import {name}\nprint({name}(41))\n"),
        )
        .unwrap();
        let program = imre_compiler::compile_file(&entry, None, &options).unwrap();
        assert_fixed([program.llvm_ir.as_str()]);
    }
}

#[test]
fn syntax_errors_keep_their_original_diagnostic() {
    let source = "def broken(:\n    pass\n";
    let error = imre_compiler::check(source).unwrap_err();
    assert!(error.contains("Expected a parameter"), "{error}");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("broken.py");
    std::fs::write(&path, source).unwrap();
    let error = imre_compiler::check_file(&path, None).unwrap_err();
    assert!(
        error.contains("broken.py") && error.contains("Expected a parameter"),
        "{error}"
    );
}

#[test]
fn documented_python_examples_compile_natively() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("example.py");
    for (name, markdown) in [
        ("README.md", include_str!("../../../README.md")),
        ("docs/subset.md", include_str!("../../../docs/subset.md")),
        (
            "docs/native-only.md",
            include_str!("../../../docs/native-only.md"),
        ),
    ] {
        let blocks = markdown.split("```python\n").skip(1);
        assert!(
            blocks.clone().next().is_some(),
            "no Python examples in {name}"
        );
        for (index, block) in blocks.enumerate() {
            let (source, _) = block
                .split_once("\n```")
                .expect("unterminated Python example");
            std::fs::write(&path, source).unwrap();
            let program = imre_compiler::compile_file(&path, None, &CompileOptions::default())
                .unwrap_or_else(|error| panic!("{name} example {}: {error}", index + 1));
            assert_fixed([program.llvm_ir.as_str()]);
        }
    }
}

#[test]
fn checking_and_building_report_the_same_invalid_operand() {
    let source = "print('marker'.replace('m', 1))\n";
    let error = imre_compiler::check(source).unwrap_err();
    assert!(error.contains("str") && error.contains("int"), "{error}");
    assert_eq!(
        imre_compiler::compile(source, &CompileOptions::default()).unwrap_err(),
        error
    );
}

#[test]
fn builtin_aliases_are_rejected_and_local_definitions_remain_callable() {
    for (name, args) in [
        ("eval", "'6 * 7'"),
        ("exec", "'print(42)'"),
        ("compile", "'print(42)', 'source.py', 'exec'"),
    ] {
        let source = format!("from builtins import {name} as run\nrun({args})\n");
        let error = imre_compiler::check(&source).unwrap_err();
        assert!(error.contains(name) && error.contains(":2:"), "{error}");
    }
    let source = "def eval(x: int) -> int:\n    return x + 1\nprint(eval(41))\n";
    let ir = imre_compiler::compile(source, &CompileOptions::default()).unwrap();
    assert_fixed([ir.as_str()]);
}

#[test]
fn optional_backends_refuse_the_same_untaken_eval_as_check() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cold.py");
    std::fs::write(&path, format!("{COLD}\nprint(inc(41))\n")).unwrap();
    let options = CompileOptions::default();
    let expected = imre_compiler::check_file(&path, None).unwrap_err();
    assert!(expected.contains("eval"), "{expected}");
    assert_eq!(imre_compiler::explain_file(&path).unwrap_err(), expected);
    #[cfg(feature = "cranelift")]
    assert_eq!(
        imre_compiler::compile_cranelift(&path, None, &options, true)
            .err()
            .expect("Cranelift accepted eval"),
        expected
    );
    #[cfg(feature = "managed-dotnet")]
    assert_eq!(
        imre_compiler::managed_graph::compile_application(&path, None, "cold", &options)
            .unwrap_err(),
        expected
    );
    assert!(imre_compiler::compile_file(&path, None, &options).is_err());
}

#[test]
fn explicit_stdlib_sources_are_checked_inputs_and_local_shadows_stay_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let entry = temp.path().join("entry.py");
    let library = temp.path().join("Lib");
    std::fs::create_dir(&library).unwrap();
    let provider = library.join("token.py");
    std::fs::write(&entry, "from token import ENDMARKER\nprint(ENDMARKER)\n").unwrap();
    std::fs::write(&provider, "ENDMARKER = 0\n").unwrap();
    let options = CompileOptions {
        stdlib_dir: Some(library.clone()),
        ..Default::default()
    };
    let error = imre_compiler::check_file(&entry, None).unwrap_err();
    assert!(
        error.contains("unsupported standard-library import"),
        "{error}"
    );
    imre_compiler::check_file_with_options(&entry, None, &options).unwrap();
    let compiled = imre_compiler::compile_file(&entry, None, &options).unwrap();
    assert_fixed([compiled.llvm_ir.as_str()]);
    assert!(compiled.source_inputs.fresh());
    std::fs::write(&provider, "ENDMARKER = eval(input())\n").unwrap();
    assert!(!compiled.source_inputs.fresh());
    let error = imre_compiler::check_file_with_options(&entry, None, &options).unwrap_err();
    assert!(
        error.contains("token.py") && error.contains("eval"),
        "{error}"
    );

    std::fs::write(&provider, "ENDMARKER = 0\n").unwrap();
    std::fs::write(temp.path().join("token.py"), "ENDMARKER = 1\n").unwrap();
    let error = imre_compiler::check_file_with_options(&entry, None, &options).unwrap_err();
    assert!(error.contains("shadowing"), "{error}");
}
