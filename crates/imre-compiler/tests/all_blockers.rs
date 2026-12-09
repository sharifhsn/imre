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
        "main.py: native-only compilation refused the general-purpose Python runtime: \
         main.py:19:5: Imre: unsupported statement in the Imre subset\n"
    );
}

/// A refused module-level statement stops its module's initializer for the rest of the
/// pass, and the readers of every later module value then report it as uninitialized.
/// Those reports are not blockers: they are gone once the statement is taken out.
#[test]
fn a_stopped_initializer_does_not_list_the_readers_of_later_module_values() {
    let directory = fixture().with_file_name("all_blockers_initializer");
    let output = Command::new(env!("CARGO_BIN_EXE_imre"))
        .arg("check")
        .arg(directory.join("main.py"))
        .arg("--all-blockers")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let prefix = format!("{}/", directory.display());
    let listed = String::from_utf8(output.stdout)
        .unwrap()
        .replace(&prefix, "");
    assert!(
        !listed.contains("module value is not initialized"),
        "{listed}"
    );
    assert_eq!(
        listed,
        std::fs::read_to_string(directory.join("expected.txt")).unwrap()
    );
}

/// The site fills each module's bar by its share of definitions that compile, so the
/// counts are pinned here and not only in `expected.json`.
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
