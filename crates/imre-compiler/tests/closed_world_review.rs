//! Review reproductions for closed-world guard folding. Each program is compared with
//! the output CPython gives; programs CPython runs must not become compile errors.
use std::path::Path;
use std::process::Command;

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

fn checks(root: &Path) -> Result<(), String> {
    imre_compiler::check_file(&root.join("main.py"), None)
}

#[test]
fn a_module_that_raises_import_error_takes_the_handler() {
    let root = project(&[
        (
            "winonly.py",
            "import sys\n\nif sys.platform != \"win32\":\n    raise ImportError(\"winonly requires Windows\")\n\nVALUE = 1\n",
        ),
        (
            "main.py",
            "try:\n    import winonly\nexcept ImportError:\n    winonly = None\n\nprint(\"winonly missing:\", winonly is None)\n",
        ),
    ]);
    native_output(root.path(), "winonly missing: True\n");
}

#[test]
fn a_conditional_raise_keeps_the_guard() {
    // The fold cannot tell whether the module raises, so the try stays a run-time
    // handler, which the native subset refuses instead of dropping it.
    let root = project(&[
        ("maybe.py", "import os\n\nif os.environ.get(\"X\"):\n    raise ImportError(\"no\")\n"),
        (
            "main.py",
            "try:\n    import maybe\nexcept ImportError:\n    maybe = None\n\nprint(maybe is None)\n",
        ),
    ]);
    assert!(checks(root.path()).is_err());
}

#[test]
fn boolean_operands_before_the_deciding_one_still_run() {
    let root = project(&[(
        "main.py",
        r#"import sys


def probe() -> bool:
    print("probe ran")
    return False


def other() -> bool:
    print("other ran")
    return True


if probe() and sys.platform == "win32":
    print("windows branch")
else:
    print("posix branch")

if other() or sys.version_info >= (3,):
    print("modern branch")
"#,
    )]);
    native_output(
        root.path(),
        "probe ran\nposix branch\nother ran\nmodern branch\n",
    );
}

#[test]
fn a_failing_import_keeps_the_names_it_bound_first() {
    let root = project(&[(
        "main.py",
        "try:\n    import json, imre_review_not_installed\nexcept ImportError:\n    pass\n\nprint(json.dumps([1, 2]))\n",
    )]);
    native_output(root.path(), "[1, 2]\n");
}

#[test]
fn every_guard_sees_the_same_answer_for_a_shipped_module() {
    let probe = "try:\n    import pkgutil\nexcept ImportError:\n    HAVE = False\nelse:\n    HAVE = True\n";
    let root = project(&[
        ("probe_first.py", probe),
        ("probe_second.py", probe),
        (
            "main.py",
            "import probe_first\nimport pkgutil\nimport probe_second\n\nprint(probe_first.HAVE, probe_second.HAVE)\n",
        ),
    ]);
    checks(root.path()).unwrap();
}

#[test]
fn missing_names_and_attributes_take_the_handler() {
    let root = project(&[
        ("helper.py", "def slow_path() -> int:\n    return 1\n"),
        (
            "lib.py",
            "try:\n    import helper\n    fast = helper.fast_path\nexcept (ImportError, AttributeError):\n    fast = None\n",
        ),
        (
            "main.py",
            r#"try:
    from helper import fast_path
except ImportError:
    fast_path = None

from helper import slow_path
import lib

print("fast_path missing:", fast_path is None, lib.fast is None)
print(slow_path())
"#,
        ),
    ]);
    native_output(root.path(), "fast_path missing: True True\n1\n");
}

#[test]
fn a_name_that_left_a_standard_library_module_takes_the_handler() {
    let root = project(&[(
        "main.py",
        "try:\n    from collections import Mapping\nexcept ImportError:\n    from collections.abc import Mapping\n\nprint(Mapping is not None)\n",
    )]);
    checks(root.path()).unwrap();
}

#[test]
fn an_extension_member_is_missing_by_either_spelling() {
    let root = project(&[
        ("fastpkg/__init__.py", "def pure(x: int) -> int:\n    return x + 1\n"),
        ("fastpkg/_speedups.cpython-314-x86_64-linux-gnu.so", ""),
        (
            "lib_a.py",
            "try:\n    from fastpkg._speedups import accelerate\nexcept ImportError:\n    accelerate = None\n",
        ),
        (
            "lib_b.py",
            "try:\n    from fastpkg import _speedups\nexcept ImportError:\n    _speedups = None\n",
        ),
        (
            "main.py",
            "import lib_a\nimport lib_b\n\nprint(lib_a.accelerate is None, lib_b._speedups is None)\n",
        ),
    ]);
    checks(root.path()).unwrap();
}

#[test]
fn a_dependency_import_selected_by_its_own_guard_is_scanned() {
    let root = project(&[
        (
            "dep.py",
            "import sys\n\nif sys.version_info >= (3, 8):\n    import imre_review_not_installed_backport\n\nVALUE = 1\n",
        ),
        (
            "main.py",
            "try:\n    import dep\nexcept ImportError:\n    dep = None\n\nprint(\"dep missing:\", dep is None)\n",
        ),
    ]);
    native_output(root.path(), "dep missing: True\n");
}

#[test]
fn a_declaration_keeps_its_annotation() {
    let root = project(&[
        (
            "lib.py",
            r#"from typing import Optional

_cache: Optional[dict[str, int]]
_cache = None


def get() -> dict[str, int]:
    global _cache
    if _cache is None:
        _cache = {"built": 1}
    return _cache
"#,
        ),
        ("main.py", "import lib\n\nprint(lib.get(), lib.get())\n"),
    ]);
    // The store of a dict is checked against the declared Optional, not against None.
    if let Err(error) = checks(root.path()) {
        assert!(!error.contains("expected None"), "{error}");
    }
}

#[test]
fn declarations_initialized_by_a_chained_assignment_keep_their_annotations() {
    // The shape of setuptools-scm `_version.py` files (urllib3, dateutil).
    let root = project(&[
        (
            "ver.py",
            r#"from __future__ import annotations

version: str
__version__: str
__version_tuple__: tuple[int | str, ...]
version_tuple: tuple[int | str, ...]
commit_id: str | None
__commit_id__: str | None

__version__ = version = '2.8.0'
__version_tuple__ = version_tuple = (2, 8, 0)

__commit_id__ = commit_id = None
"#,
        ),
        (
            "main.py",
            "import ver\n\nprint(ver.__version__, ver.version, ver.__version_tuple__, ver.commit_id)\n",
        ),
    ]);
    native_output(root.path(), "2.8.0 2.8.0 (2, 8, 0) None\n");
}

#[test]
fn a_chained_declaration_that_is_written_again_keeps_its_annotation() {
    let root = project(&[
        (
            "lab.py",
            "label: str | None\n\nlabel = other = None\n\n\ndef set_label(text: str) -> None:\n    global label\n    label = text\n\n\ndef get() -> str:\n    value = label\n    if value is None:\n        return \"\"\n    return value\n",
        ),
        (
            "main.py",
            "import lab\n\nlab.set_label(\"x\")\nprint(lab.get(), lab.other is None)\n",
        ),
    ]);
    native_output(root.path(), "x True\n");
}

#[test]
fn a_guard_reading_an_attribute_of_its_own_import_folds() {
    // urllib3/connection.py: the protected suite reads an attribute of the module it
    // just imported, under `except (ImportError, AttributeError)`.
    let root = project(&[
        ("main.py", "import pkg.conn\n\nprint(pkg.conn.X, pkg.conn.SEP)\n"),
        ("pkg/__init__.py", ""),
        ("pkg/_base.py", "X = 1\n"),
        (
            "pkg/conn.py",
            "try:\n    import os\n\n    SEP = os.sep\nexcept (ImportError, AttributeError):\n    os = None\n    SEP = \"?\"\n\nfrom ._base import X\n",
        ),
    ]);
    native_output(root.path(), "1 /\n");
}

#[test]
fn a_guard_over_a_module_using_the_shipped_encodings_folds() {
    // requests/__init__.py over charset_normalizer/constant.py: the shipped encodings
    // package imports a member the compiler provides and the `_codecs` stub lacks.
    let root = project(&[
        (
            "aliased.py",
            "from encodings.aliases import aliases\n\nVERSION = \"1.0\"\nKNOWN = \"utf8\" in aliases\n",
        ),
        (
            "main.py",
            "try:\n    from aliased import KNOWN, VERSION\nexcept ImportError:\n    VERSION = None\n    KNOWN = False\nprint(VERSION, KNOWN)\n",
        ),
    ]);
    // The import folds; whatever the shipped encodings package still refuses is
    // reported where it is, not as a run-time protected import.
    if let Err(error) = checks(root.path()) {
        assert!(!error.contains("a protected import"), "{error}");
    }
}

#[test]
fn a_literal_flag_set_by_a_folded_guard_selects_its_branch() {
    // requests/compat.py: the flag the protected suite would set stays False.
    let root = project(&[
        (
            "compat.py",
            "has_fast = False\ntry:\n    import imre_review_not_installed as fast\n\n    has_fast = True\nexcept ImportError:\n    import json\n\nif has_fast:\n    from imre_review_not_installed import dumps\nelse:\n    from json import dumps\n\nimport os\n\nSEP = os.sep\n",
        ),
        ("main.py", "import compat\n\nprint(compat.has_fast, compat.dumps([1]), compat.SEP)\n"),
    ]);
    native_output(root.path(), "False [1] /\n");
}

#[test]
fn a_flag_a_function_can_rewrite_keeps_its_branch() {
    let root = project(&[
        (
            "compat.py",
            "has_fast = False\n\n\ndef enable() -> None:\n    global has_fast\n    has_fast = True\n\n\nif has_fast:\n    from imre_review_not_installed import dumps\nelse:\n    from json import dumps\n",
        ),
        ("main.py", "import compat\n\nprint(compat.dumps([1]))\n"),
    ]);
    // The `if` is not decided, so its imports stay inside a conditional statement.
    let error = checks(root.path()).unwrap_err();
    assert!(error.contains("compat.py:10:5"), "{error}");
}

#[test]
fn a_flag_decides_only_a_guard_that_chooses_between_imports() {
    // urllib3/connection.py: `if not ssl:` swaps a class, so it stays a run-time test
    // even though the folded handler bound `ssl = None`.
    let root = project(&[
        (
            "compat.py",
            "try:\n    import imre_review_not_installed as fast\nexcept ImportError:\n    fast = None\n\n\nclass Real:\n    pass\n\n\nclass Dummy:\n    pass\n\n\nif not fast:\n    Real = Dummy\n\nChosen = Real\n",
        ),
        ("main.py", "import compat\n\nprint(compat.Chosen is compat.Dummy)\n"),
    ]);
    if let Err(error) = checks(root.path()) {
        assert!(!error.contains("cannot be rebound"), "{error}");
    }
}
