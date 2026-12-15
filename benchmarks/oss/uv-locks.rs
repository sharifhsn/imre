//! References for uv's two CI checks on the pinned Cargo.lock histories.
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::{env, fs};

#[derive(Deserialize, Eq, PartialEq, Hash, Ord, PartialOrd)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

#[derive(Deserialize)]
struct Lockfile {
    #[serde(default)]
    package: Vec<Package>,
}

fn packages(text: &str) -> impl Iterator<Item = Package> {
    toml::from_str::<Lockfile>(text)
        .unwrap()
        .package
        .into_iter()
}

fn windows(path: &str) -> String {
    packages(&fs::read_to_string(path).unwrap())
        .find(|p| p.name == "windows")
        .map_or_else(|| "None".to_owned(), |p| p.version)
}

fn trampoline() -> ExitCode {
    let workspace = windows("Cargo.lock");
    let trampoline = windows("crates/uv-trampoline/Cargo.lock");
    println!("workspace:       windows {workspace}");
    println!("uv-trampoline:   windows {trampoline}");
    if workspace != trampoline {
        eprintln!(
            "\n::error::windows crate version mismatch! workspace uses {workspace} but uv-trampoline uses {trampoline}"
        );
        return ExitCode::FAILURE;
    }
    println!("\nVersions match.");
    ExitCode::SUCCESS
}

fn git(args: &[&str]) -> String {
    let output = Command::new("git").args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

fn external(rev: &str, path: &str) -> HashSet<Package> {
    packages(&git(&["show", &format!("{rev}:{path}")]))
        .filter(|p| p.source.is_some())
        .collect()
}

fn changes(base: &str, head: &str) -> ExitCode {
    let changes = git(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--name-status",
        "-z",
        base,
        head,
        "--",
        ":(glob)**/Cargo.lock",
    ]);
    let mut fields = changes.split_terminator('\0');
    let mut failed = false;
    while let Some(status) = fields.next() {
        let path = fields.next().unwrap();
        if status == "D" {
            if Path::new(path).with_file_name("Cargo.toml").is_file() {
                println!("::error::Cargo workspace is missing its lockfile: '{path}'");
                failed = true;
            }
            continue;
        }
        let before = if status == "A" {
            HashSet::new()
        } else {
            external(base, path)
        };
        let after = external(head, path);
        let mut added: Vec<_> = after.difference(&before).collect();
        added.sort_unstable();
        for p in added {
            let checksum = p
                .checksum
                .as_ref()
                .map_or_else(|| "None".to_owned(), |v| format!("'{v}'"));
            println!(
                "::error::'{path}' introduces '{}' '{}' (source: '{}', checksum: {checksum}).",
                p.name,
                p.version,
                p.source.as_ref().unwrap()
            );
            failed = true;
        }
    }
    if failed {
        println!(
            "::error::Cargo.lock changes in pull requests from forks must be submitted from a {} branch.",
            env::var("GH_REPOSITORY").unwrap()
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => trampoline(),
        [base, head] => changes(base, head),
        _ => panic!("expected no arguments or two Git revisions"),
    }
}
