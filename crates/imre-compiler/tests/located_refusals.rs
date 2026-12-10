//! A refusal names its file, line and column exactly once, in the ordinary check
//! and in `--all-blockers`, which can then take the statement out and go on.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/located_refusals")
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

/// Each line of `expected.txt`: the entry, then the diagnostic it must report.
fn expected() -> Vec<(String, String)> {
    std::fs::read_to_string(fixture().join("expected.txt"))
        .unwrap()
        .lines()
        .map(|line| {
            let (entry, diagnostic) = line.split_once(' ').unwrap();
            (entry.to_owned(), diagnostic.to_owned())
        })
        .collect()
}

#[test]
fn the_ordinary_check_names_the_file_line_and_column_once() {
    for (entry, diagnostic) in expected() {
        let output = check(&entry, &[]);
        assert_eq!(output.status.code(), Some(1), "{entry}");
        assert_eq!(
            relative(&output.stderr),
            format!(
                "{entry}: native-only compilation refused the general-purpose Python runtime: {diagnostic}\n"
            )
        );
    }
}

#[test]
fn every_blocker_mode_takes_the_refusal_out_and_finishes() {
    for (entry, diagnostic) in expected() {
        let output = check(&entry, &["--all-blockers"]);
        assert_eq!(output.status.code(), Some(1), "{entry}");
        let listed = relative(&output.stdout);
        assert_eq!(listed.lines().next(), Some(diagnostic.as_str()), "{entry}");
        let summary = relative(&output.stderr);
        assert!(
            !summary.contains("could not take out"),
            "{entry}: {summary}"
        );
    }
}
