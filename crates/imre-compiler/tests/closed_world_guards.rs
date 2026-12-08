//! Module-level guards that are fixed in a closed native program compile natively
//! and run with the output CPython produces for the same sources.
use std::path::Path;
use std::process::Command;

const FILES: &[(&str, &str)] = &[
    ("pkg/__init__.py", ""),
    (
        "pkg/util.py",
        "def twice(x: int) -> int:\n    return 2 * x\n",
    ),
    // Optional accelerators that are not installed: the handlers run.
    (
        "pkg/codecs.py",
        r#"from __future__ import annotations

import io

try:
    try:
        import imre_missing_brotlicffi as brotli  # type: ignore[import-not-found]
    except ImportError:
        import imre_missing_brotli as brotli  # type: ignore[import-not-found]
except ImportError:
    brotli = None

try:
    import imre_missing_zstandard as zstd  # type: ignore[import-not-found]
except (ImportError, AttributeError):
    HAS_ZSTD = False
else:
    HAS_ZSTD = True

from . import util


def describe() -> str:
    return f"{brotli is None} {HAS_ZSTD} {util.twice(21)}"
"#,
    ),
    // Fixed version and platform tests select one branch.
    (
        "pkg/compat.py",
        r#"import sys

if sys.version_info >= (3, 11):
    from math import sqrt

    def kind() -> str:
        return "new"
else:
    from cmath import sqrt  # type: ignore[assignment]

    def kind() -> str:
        return "old"

if sys.platform == "win32" or not sys.version_info >= (3, 8):
    POSIX = False
else:
    POSIX = True
"#,
    ),
    // Annotation-only declarations initialized by later assignments.
    (
        "pkg/_version.py",
        "version: str\nversion_tuple: tuple[int, int]\n\nversion = '1.2'\nversion_tuple = (1, 2)\n",
    ),
    // A package computes values from earlier bindings before importing a child
    // that reads one of them while it initializes.
    (
        "meta/__init__.py",
        r#"def version_text(major: int, minor: int) -> str:
    return f"{major}.{minor}"


__version_info__ = (3, 2)
__version__ = version_text(__version_info__[0], __version_info__[1])
__author__ = "someone"

from .helpers import shout
"#,
    ),
    (
        "meta/helpers.py",
        r#"from . import __version__ as parent_version

LOADED_WITH = f"helpers saw {parent_version}"


def shout(text: str) -> str:
    return text.upper()
"#,
    ),
    (
        "main.py",
        r#"from pkg import codecs, compat
from pkg import _version
import meta
from meta import helpers

print(codecs.describe())
print(compat.kind(), compat.POSIX, compat.sqrt(36.0))
print(_version.version, _version.version_tuple)
print(meta.__version__, meta.shout("ok"), meta.__author__, helpers.LOADED_WITH)
"#,
    ),
];

fn write_project(root: &Path) {
    for (path, text) in FILES {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn folded_module_guards_build_natively_and_match_cpython() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    write_project(root.path());
    let mut build = Command::new(env!("CARGO_BIN_EXE_imre"));
    build
        .current_dir(root.path())
        .args(["build", "main.py", "-q", "--no-cache", "-o", "main-native"]);
    // A test binary outside the release tree can link a separately built runtime.
    if let Some(runtime) = std::env::var_os("IMRE_TEST_RUNTIME") {
        build.arg("--runtime").arg(runtime);
    }
    let built = build.output().unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let native = Command::new(root.path().join("main-native"))
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    let native = String::from_utf8(native.stdout).unwrap();
    assert_eq!(
        native,
        "True False 42\nnew True 6.0\n1.2 (1, 2)\n3.2 OK someone helpers saw 3.2\n"
    );
    // CPython is the reference where it is installed.
    if let Ok(reference) = Command::new("python3")
        .current_dir(root.path())
        .args(["-B", "main.py"])
        .output()
        && reference.status.success()
    {
        assert_eq!(native, String::from_utf8(reference.stdout).unwrap());
    }
}

#[test]
fn an_unresolved_optional_import_does_not_block_later_imports() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    write_project(root.path());
    let path = root.path().join("pkg/codecs.py");
    imre_compiler::check_file(&root.path().join("main.py"), None).unwrap();
    // The same module with a resolvable import keeps its protected suite.
    let source = std::fs::read_to_string(&path)
        .unwrap()
        .replace("imre_missing_zstandard", "pkg.util");
    std::fs::write(&path, source).unwrap();
    imre_compiler::check_file(&root.path().join("main.py"), None).unwrap();
}
