//! Module-level rules of a closed native program: self-aliases of imported names,
//! augmented writes to module values, host-fixed `os.name` and `hasattr` guards, and
//! imports after module statements, compared with the output CPython produces.
use std::path::Path;
use std::process::Command;

const FILES: &[(&str, &str)] = &[
    ("vers/_version.py", "__version__ = \"2.1\"\n"),
    // `__version__ = __version__` rebinds the imported object to itself.
    (
        "vers/__init__.py",
        r#"from ._version import __version__

__author__ = "someone"
__version__ = __version__
"#,
    ),
    // Augmented assignments update module values, from functions and from the module.
    (
        "counter.py",
        r#"hits = 0
scale = 0.5
label = "a"


def bump(step: int) -> int:
    global hits
    hits += step
    return hits


def grow() -> float:
    global scale, label
    scale *= 2
    label += "b"
    return scale


hits += 10
"#,
    ),
    // Host-fixed guards fold, so the later import follows only literal values.
    (
        "plat.py",
        r#"import builtins
import os
import typing

if os.name == "nt":
    SEP = "\\"
else:
    SEP = "/"

if hasattr(typing, "Self") and not hasattr(builtins, "sentinel"):
    MODERN = True
else:
    MODERN = False

import json
import unicodedata

DUMPED = json.dumps({"sep": SEP, "modern": str(MODERN)})


def letter(point: int) -> str:
    return unicodedata.name(chr(point))
"#,
    ),
    ("noisy.py", "print(\"noisy init\")\nVALUE = 7\n"),
    // The entry's first statements run before the imported module initializes.
    (
        "main.py",
        r#"LIMIT = 3
print("start", LIMIT)
import noisy
import vers
import counter
import plat

print(noisy.VALUE, vers.__version__, vers.__author__)
print(counter.hits, counter.bump(2), counter.bump(3), counter.hits)
print(counter.grow(), counter.grow(), counter.label)
print(plat.SEP, plat.MODERN, plat.DUMPED, plat.letter(0x3B1))
"#,
    ),
];

const EXPECTED: &str = "start 3\nnoisy init\n7 2.1 someone\n10 12 15 15\n1.0 2.0 abb\n/ True {\"sep\": \"/\", \"modern\": \"True\"} GREEK SMALL LETTER ALPHA\n";

fn write_project(root: &Path) {
    for (path, text) in FILES {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
#[cfg(unix)]
fn module_rules_build_natively_and_match_cpython() {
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
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let native = Command::new(root.path().join("main-native"))
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    let native = String::from_utf8(native.stdout).unwrap();
    assert_eq!(native, EXPECTED);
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
fn an_entry_import_after_a_call_that_reads_it_is_refused() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    write_project(root.path());
    // The local function reads a name that only the later import binds. CPython raises
    // NameError here; a function that reads only earlier names may run before imports.
    std::fs::write(
        root.path().join("main.py"),
        "def first() -> int:\n    return noisy.VALUE\n\n\nLIMIT = first()\nimport noisy\nprint(LIMIT, noisy.VALUE)\n",
    )
    .unwrap();
    let error = imre_compiler::check_file(&root.path().join("main.py"), None).unwrap_err();
    assert!(error.contains("imports must precede executable module statements"), "{error}");
}
