//! `imre check --all-blockers` on the checked-in multi-module fixture: the lines it
//! prints, the JSON report, and the ordinary check it must leave alone.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/all_blockers")
        .canonicalize()
        .unwrap()
}

fn check(entry: &str, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_imre"))
        .arg("check")
        .arg(fixture().join(entry))
        .args(flags)
        .output()
        .unwrap()
}

/// Output with the fixture directory taken out of every path.
fn relative(bytes: &[u8]) -> String {
    let directory = format!("{}/", fixture().display());
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace(&directory, "")
}

fn expected(name: &str) -> String {
    std::fs::read_to_string(fixture().join(name)).unwrap()
}

#[test]
fn every_blocker_is_listed_once_and_the_cascade_is_marked() {
    let output = check("main.py", &["--all-blockers"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(relative(&output.stdout), expected("expected.txt"));
    assert_eq!(
        relative(&output.stderr),
        "imre: 4 blockers, 1 cascade; no blocker in 1 of 3 modules\n"
    );
}

#[test]
fn the_json_report_names_modules_definitions_and_cascades() {
    let output = check("main.py", &["--blockers-json", "-"]);
    assert_eq!(output.status.code(), Some(1));
    let mut actual: serde_json::Value = serde_json::from_str(&relative(&output.stdout)).unwrap();
    // The number of passes depends on how many reports one pass of the checker yields.
    assert!(actual["passes"].as_u64().unwrap() >= 2);
    actual.as_object_mut().unwrap().remove("passes");
    let expected: serde_json::Value = serde_json::from_str(&expected("expected.json")).unwrap();
    assert_eq!(actual, expected);
}

#[test]
fn a_clean_program_lists_nothing_and_succeeds() {
    let output = check("report.py", &["--all-blockers"]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(
        relative(&output.stderr),
        "imre: 0 blockers, 0 cascades; no blocker in 1 of 1 module\n"
    );
}

#[test]
fn the_ordinary_check_still_stops_at_the_first_diagnostic() {
    let output = check("main.py", &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        relative(&output.stderr),
        concat!(
            "main.py:20:9: Imre: del cannot release a local of this type\n",
            "   |\n",
            "20 |     del side\n",
            "   |         ^^^^\n",
        )
    );
}

/// The lines `--all-blockers` prints for `main.py` of another fixture directory, with
/// that directory taken out of every path.
fn listed(fixture_name: &str, flags: &[&str]) -> String {
    let directory = fixture().with_file_name(fixture_name);
    let output = Command::new(env!("CARGO_BIN_EXE_imre"))
        .current_dir(&directory)
        .arg("check")
        .arg(directory.join("main.py"))
        .args(flags)
        .arg("--all-blockers")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let listed = String::from_utf8(output.stdout)
        .unwrap()
        .replace(&format!("{}/", directory.display()), "");
    assert_eq!(
        listed,
        std::fs::read_to_string(directory.join("expected.txt")).unwrap()
    );
    listed
}

/// A refused module-level statement stops its module's initializer for the rest of the
/// pass, and the readers of every later module value then report it as uninitialized.
/// Those reports are not blockers: they are gone once the statement is taken out.
#[test]
fn a_stopped_initializer_does_not_list_the_readers_of_later_module_values() {
    let listed = listed("all_blockers_initializer", &[]);
    assert!(!listed.contains("module value is not initialized"));
}

/// A missing fixed binding affects both the import and its later readers.
#[test]
fn a_reader_of_a_package_value_is_a_cascade_of_the_statement_that_binds_it() {
    let listed = listed("all_blockers_package", &["--site-packages", "site"]);
    assert!(!listed.contains("module value is not initialized"));
    assert!(listed.starts_with("site/pkg/constant.py:6:11: Imre: cannot find `sys` in this scope"));
}

/// The site fills each module's bar by its share of definitions that compile, so the
/// counts are pinned here and not only in `expected.json`.
/// `report` also defines `typed` under `if TYPE_CHECKING:`; it never runs, so it is not
/// one of the module's definitions.
#[test]
fn the_definition_counts_of_the_fixture_stay_stable() {
    let output = check("main.py", &["--blockers-json", "-"]);
    let live: serde_json::Value = serde_json::from_str(&relative(&output.stdout)).unwrap();
    let stored: serde_json::Value = serde_json::from_str(&expected("expected.json")).unwrap();
    for report in [&live, &stored] {
        let counts: Vec<(&str, u64, usize)> = report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|module| {
                (
                    module["module"].as_str().unwrap(),
                    module["definitions"].as_u64().unwrap(),
                    module["failed_definitions"].as_array().unwrap().len(),
                )
            })
            .collect();
        assert_eq!(
            counts,
            [("geometry", 6, 3), ("main", 3, 1), ("report", 1, 0)]
        );
    }
}

/// The fixed checker refuses the exception initializer at the class definition.
/// The derived class and its use both depend on that declaration.
#[test]
fn a_use_of_a_class_without_a_fixed_layout_names_the_located_reason() {
    let directory = fixture().with_file_name("all_blockers_layout");
    let output = Command::new(env!("CARGO_BIN_EXE_imre"))
        .arg("check")
        .arg(directory.join("main.py"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr)
        .unwrap()
        .replace(&format!("{}/", directory.display()), "");
    assert_eq!(
        stderr,
        concat!(
            "main.py:1:1: Imre: use a pass-only body or a fixed initializer with one call to super().__init__()\n",
            "  |\n",
            "1 | / class LookupFailed(Exception):\n",
            "2 | |     def __init__(self, key: str, strict: bool) -> None:\n",
            "3 | |         if strict:\n",
            "4 | |             self.key = key\n",
            "5 | |         else:\n",
            "6 | |             self.key = \"\"\n",
            "7 | |         super().__init__(key)\n",
            "  | |_____________________________^\n",
        )
    );
    listed("all_blockers_layout", &[]);
}

/// The native checker rejects method decorators before reaching the implementation.
/// Each distinct location should appear exactly once, even across repeated passes.
#[test]
fn native_method_decorators_are_reported_once_per_location() {
    let output = check("overloads.py", &["--all-blockers"]);
    assert_eq!(output.status.code(), Some(1));
    let listed = relative(&output.stdout);
    for line in [11, 14, 17] {
        let message = format!(
            "overloads.py:{line}:5: Imre: unsupported method decorator on a fixed-layout class"
        );
        assert_eq!(listed.matches(&message).count(), 1, "{listed}");
    }
}

#[test]
fn inert_package_statements_do_not_turn_following_imports_into_blockers() {
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("main.py");
    let package = root.path().join("pkg");
    std::fs::create_dir(&package).unwrap();
    let init = package.join("__init__.py");
    std::fs::write(&entry, "from pkg import A, B, C\nprint(A, B, C)\n").unwrap();
    std::fs::write(package.join("data.py"), "A = 1\nB = 2\nC = 3\n").unwrap();
    let reexports = "from .data import A\nfrom .data import B\nfrom .data import C\n";
    let run = |prefix: &str| {
        std::fs::write(&init, format!("{prefix}\n{reexports}")).unwrap();
        Command::new(env!("CARGO_BIN_EXE_imre"))
            .arg("check")
            .arg(&entry)
            .args(["--all-blockers", "--reachable-only"])
            .output()
            .unwrap()
    };
    let clean = run("pass");
    assert!(
        clean.status.success(),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    let missing = run("from .data import Missing");
    let message = String::from_utf8(missing.stdout).unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("1 blocker, 0 cascades"));
    assert!(message.contains("Missing"), "{message}");
    assert!(!message.contains("imports must precede"), "{message}");
    assert!(!message.contains("pkg.A"), "{message}");
    // An actual side effect still requires runtime import ordering.
    let active = run("print('initializing')");
    assert!(!active.status.success());
    assert!(String::from_utf8_lossy(&active.stdout).contains("imports must precede"));
}
