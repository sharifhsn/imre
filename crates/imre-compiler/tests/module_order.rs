//! Closed statements before a later import in imported modules: each program builds
//! natively and prints what CPython prints, in the same order of module initialization.
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixture(name: &str) -> tempfile::TempDir {
    let source: PathBuf = [env!("CARGO_MANIFEST_DIR"), "../../tests/fixtures/module_values", name]
        .iter()
        .collect();
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    copy(&source, root.path());
    root
}

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

/// Build `main.py` natively, run it, and compare with CPython where it is installed.
fn native_output(root: &Path, expected: &str) {
    let mut build = Command::new(env!("CARGO_BIN_EXE_imre"));
    build
        .current_dir(root)
        .args(["build", "main.py", "-q", "--no-cache", "-o", "main-native"]);
    if let Some(runtime) = std::env::var_os("IMRE_TEST_RUNTIME") {
        build.arg("--runtime").arg(runtime);
    }
    let built = build.output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let native = Command::new(root.join("main-native")).current_dir(root).output().unwrap();
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    assert_eq!(String::from_utf8(native.stdout).unwrap(), expected);
    if let Ok(reference) = Command::new("python3")
        .current_dir(root)
        .args(["-B", "main.py"])
        .output()
        && reference.status.success()
    {
        assert_eq!(String::from_utf8(reference.stdout).unwrap(), expected);
    }
}

fn refused(root: &Path) -> String {
    imre_compiler::check_file(&root.join("main.py"), None).unwrap_err()
}

#[test]
fn a_module_runs_its_closed_statements_before_a_later_import() {
    let root = fixture("closed_prefix_order");
    native_output(
        root.path(),
        "main start\norder start\norder before import 6 12\ndep init\norder after import 7\nmain end 6\n",
    );
}

#[test]
fn a_module_can_construct_its_closed_class_before_a_later_import() {
    let root = fixture("closed_class_before_import");
    native_output(
        root.path(),
        "marker start\nlate init\nmarker after import 5\n<missing> MISSING 5\n",
    );
}

#[test]
fn a_package_can_read_a_closed_property_before_its_child_import() {
    let root = fixture("closed_package_prefix");
    native_output(root.path(), "vpkg before child 3.3\ntools init\n3.3 help\n");
}

#[test]
fn a_function_that_reads_a_later_import_is_refused_before_it() {
    let root = project(&[
        ("main.py", "import library\n"),
        (
            "library.py",
            "def first() -> int:\n    return later.VALUE\n\n\nLIMIT = first()\nimport later\n",
        ),
        ("later.py", "VALUE = 1\n"),
    ]);
    let error = refused(root.path());
    assert!(error.contains("imports must precede executable module statements"), "{error}");
}

#[test]
fn a_class_whose_method_reads_a_later_import_is_refused_before_it() {
    let root = project(&[
        ("main.py", "import library\n"),
        (
            "library.py",
            "class Box:\n    def __init__(self) -> None:\n        self.value = later.VALUE\n\n\nBOX = Box()\nimport later\n",
        ),
        ("later.py", "VALUE = 1\n"),
    ]);
    let error = refused(root.path());
    assert!(error.contains("imports must precede executable module statements"), "{error}");
}

#[test]
fn a_module_can_hold_a_frozenset_of_string_literals() {
    // idna/core.py: a module-level `frozenset({...})` of literal strings read with `in`.
    let root = project(&[
        (
            "cats.py",
            "_RTL = frozenset({\"R\", \"AL\", \"R\"})\n\n\ndef right_to_left(category: str) -> bool:\n    return category in _RTL\n",
        ),
        (
            "main.py",
            "import cats\n\nprint(cats.right_to_left(\"R\"), cats.right_to_left(\"AL\"), cats.right_to_left(\"L\"))\n",
        ),
    ]);
    native_output(root.path(), "True True False\n");
}

#[test]
fn an_imported_module_starts_a_late_import_where_it_runs() {
    // tests/fixtures/imports/late: imports after a loop, in if/else, while and try.
    let source: PathBuf = [env!("CARGO_MANIFEST_DIR"), "../../tests/fixtures/imports/late"]
        .iter()
        .collect();
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    copy(&source, root.path());
    native_output(
        root.path(),
        "body begins\ntotal 6\nfirst starts\nfirst value 41\nsecond_mod starts\nhello body\n\
         second starts\nmode second\ncounted starts\nloop 1 5\nloop 2 5\nguarded starts 41\n\
         guarded 2\nafter guarded\nbody done 6 6\n7 hello second\n",
    );
}

#[test]
fn the_entry_module_keeps_the_import_order_refusal() {
    // The same statement order runs in an imported module (above). The entry module
    // keeps trunk's rule; lifting it there is a separate decision.
    let root = project(&[
        ("main.py", "items = [1, 2]\nfor item in items:\n    print(item)\nimport helper\n"),
        ("helper.py", "VALUE = 41\n"),
    ]);
    let error = refused(root.path());
    assert!(error.contains("imports must precede executable module statements"), "{error}");
}
