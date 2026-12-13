//! Acceptance tests for flat record storage on the .NET target (`managed_graph/flat.rs`).
//!
//! Each case runs the real `imre build --target dotnet`, runs the built DLL with `dotnet`,
//! and compares its stdout with CPython running the same source. The layout decisions come
//! from `IMRE_FLAT_STATS=1` on the build's stderr, so a case also pins which world each
//! record class lives in: a semantics-preserving fallback (reference record, generic list)
//! is checked as deliberately as the fast path.
//!
//! Requirements: `--features managed-dotnet`, `DOTNET` (path to the `dotnet` host; the
//! build also uses it for the runtime), and `PYTHON` (a CPython 3.12+ interpreter, default
//! `python3`).
#![cfg(feature = "managed-dotnet")]

use std::path::{Path, PathBuf};
use std::process::Command;

struct Built {
    stdout: String,
    /// `IMRE_FLAT_STATS` lines from the build.
    stats: Vec<String>,
}

fn dotnet() -> PathBuf {
    std::env::var_os("DOTNET")
        .map(PathBuf::from)
        .expect("DOTNET must name the dotnet host for managed acceptance tests")
}

fn python() -> PathBuf {
    std::env::var_os("PYTHON").map_or_else(|| PathBuf::from("python3"), PathBuf::from)
}

fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("managed-records-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
}

fn cpython(dir: &Path, source: &Path) -> String {
    let out = Command::new(python())
        .args(["-B", "-s"])
        .arg(source)
        .current_dir(dir)
        .output()
        .expect("run CPython");
    assert!(
        out.status.success(),
        "CPython failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Builds `source` as module `lib` (so its functions are private, like an app's library
/// modules) behind an entry `main.py` that calls `lib.main()`.
fn build(dir: &Path, source: &str) -> (std::process::Output, Vec<String>) {
    std::fs::write(dir.join("lib.py"), source).unwrap();
    std::fs::write(dir.join("main.py"), "from lib import main\n\nmain()\n").unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_imre"))
        .arg("build")
        .arg(dir.join("main.py"))
        .arg("--module-root")
        .arg(dir)
        .args(["--target", "dotnet", "-o"])
        .arg(dir.join("app"))
        .env("IMRE_FLAT_STATS", "1")
        .output()
        .expect("run imre build");
    let stats = String::from_utf8_lossy(&build.stderr)
        .lines()
        .filter(|l| l.starts_with("imre flat: "))
        .map(str::to_owned)
        .collect();
    (build, stats)
}

fn build_and_run(source: &str) -> (Built, String) {
    let dir = scratch();
    let (build, stats) = build(dir.path(), source);
    assert!(
        build.status.success(),
        "imre build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(dotnet())
        .arg(dir.path().join("app").join("app.dll"))
        .current_dir(dir.path())
        .output()
        .expect("run dotnet app");
    assert!(
        run.status.success(),
        "dotnet app failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let expected = cpython(dir.path(), &dir.path().join("main.py"));
    (
        Built {
            stdout: String::from_utf8(run.stdout).unwrap(),
            stats,
        },
        expected,
    )
}

/// Only the layout decisions, for programs the .NET backend cannot lower yet.
fn decisions_only(source: &str) -> Built {
    let dir = scratch();
    let (_, stats) = build(dir.path(), source);
    Built {
        stdout: String::new(),
        stats,
    }
}

impl Built {
    /// Every decision printed for class `name` (matched on its unqualified name).
    fn decisions(&self, name: &str) -> Vec<&str> {
        self.stats
            .iter()
            .filter_map(|line| {
                let rest = line.strip_prefix("imre flat: class ")?;
                let (_, rest) = rest.split_once(' ')?;
                let (class, decision) = rest.split_once(": ")?;
                (class == name || class.ends_with(&format!(".{name}"))).then_some(decision)
            })
            .collect()
    }

    fn assert_decision(&self, name: &str, prefix: &str) {
        let decisions = self.decisions(name);
        assert!(
            decisions.iter().any(|d| d.starts_with(prefix)),
            "{name}: expected a decision starting with {prefix:?}, got {decisions:?}\nall stats: {:#?}",
            self.stats
        );
    }

    fn refuse_decision(&self, name: &str, prefix: &str) {
        let decisions = self.decisions(name);
        assert!(
            !decisions.iter().any(|d| d.starts_with(prefix)),
            "{name}: must not be {prefix:?}, got {decisions:?}"
        );
    }
}

const SAMPLE: &str = "\
class Sample:
    timestamp: int
    value: int

    def __init__(self, timestamp: int, value: int) -> None:
        self.timestamp = timestamp
        self.value = value
";

/// The telemetry shape: lists filled by append and displays, scanned pairwise with zip,
/// read with negative and checked indexes, tested for truth and length.
#[test]
fn scanned_records_become_structs_in_typed_lists() {
    let source = format!(
        "{SAMPLE}
def load(n: int, shift: int) -> list[Sample]:
    out: list[Sample] = []
    for i in range(n):
        out.append(Sample(i, i * 7 % 13 + shift))
    return out

def error(reference: list[Sample], observed: list[Sample]) -> int:
    total = 0
    for expected, actual in zip(reference, observed, strict=True):
        delta = actual.value - expected.value
        total += delta * delta
    return total

def latest(reference: list[Sample], observed: list[Sample], limit: int) -> int:
    for expected, actual in zip(reversed(reference), reversed(observed), strict=True):
        if actual.value - expected.value > limit:
            return expected.timestamp
    return -1

def main() -> None:
    reference = load(500, 0)
    observed = load(500, 2)
    pair = [Sample(1, 2), Sample(3, 4)]
    print(f\"{{error(reference, observed)}} {{latest(reference, observed, 1)}}\")
    print(f\"{{len(pair)}} {{pair[-1].value}} {{pair[0].timestamp}} {{reference[-1].timestamp}}\")
    empty: list[Sample] = []
    if not empty and pair:
        print(\"truth ok\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "typed list");
    built.assert_decision("Sample", "struct");
}

/// A typed list is a reference: appends through one name or a callee are visible through
/// every alias, including after the backing array grows.
#[test]
fn typed_record_lists_keep_list_aliasing() {
    let source = format!(
        "{SAMPLE}
def grow(target: list[Sample], n: int) -> None:
    for i in range(n):
        target.append(Sample(i, -i))

def main() -> None:
    a: list[Sample] = []
    b = a
    grow(b, 100)
    nested: list[list[Sample]] = [a, b]
    nested[0].append(Sample(1000, 1))
    print(f\"{{len(a)}} {{len(b)}} {{len(nested[1])}} {{a[-1].timestamp}} {{b[99].value}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "typed list");
}

/// Index errors raised from typed lists carry CPython's type and message.
#[test]
fn typed_record_list_index_errors_match_cpython() {
    let source = format!(
        "{SAMPLE}
def at(xs: list[Sample], i: int) -> int:
    try:
        return xs[i].value
    except IndexError as error:
        print(\"IndexError\")
        print(str(error))
        return -1

def main() -> None:
    xs = [Sample(1, 10), Sample(2, 20)]
    print(f\"{{at(xs, 1)}} {{at(xs, -2)}} {{at(xs, 2)}} {{at(xs, -3)}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "typed list");
}

/// `is` observes identity, so the record must stay a reference type. The .NET backend
/// does not lower `is` on records yet, so this pins only the decision.
#[test]
fn identity_keeps_records_as_references() {
    let source = format!(
        "{SAMPLE}
def main() -> None:
    xs = [Sample(1, 2)]
    first = xs[0]
    again = xs[0]
    if first is again:
        print(\"same\")
"
    );
    let built = decisions_only(&source);
    built.refuse_decision("Sample", "struct");
}

/// A field written after construction must be seen through every reference to the record.
#[test]
fn mutated_records_stay_references() {
    let source = format!(
        "{SAMPLE}
def bump(xs: list[Sample]) -> None:
    xs[0].value += 5

def main() -> None:
    xs = [Sample(1, 2)]
    alias = xs[0]
    bump(xs)
    alias.timestamp = 9
    print(f\"{{xs[0].value}} {{xs[0].timestamp}} {{alias.value}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.refuse_decision("Sample", "struct");
}

/// A list of records that reaches a generic operation (here `extend`) stays a
/// `List<object>`: no value ever converts between layouts.
#[test]
fn generic_uses_keep_record_lists_generic() {
    let source = format!(
        "{SAMPLE}
def main() -> None:
    xs = [Sample(3, 1), Sample(1, 2), Sample(2, 3)]
    ys: list[Sample] = []
    ys.extend(xs)
    ys.append(Sample(4, 4))
    print(f\"{{ys[0].timestamp}} {{len(ys)}} {{len(xs)}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "generic list");
}

/// Stage 5 target: a record returned from a function (fallible and infallible) is still a
/// struct; the infallible function returns it by value, the fallible one through the typed
/// out-result protocol.
#[test]
fn returned_records_become_structs() {
    let source = format!(
        "{SAMPLE}
def make(i: int) -> Sample:
    return Sample(i, i * i)

def parse(n: int) -> Sample:
    if n < 0:
        raise ValueError(\"negative timestamp\")
    return Sample(n, n + 1)

def main() -> None:
    xs = [make(i) for i in range(10)]
    xs.append(parse(10))
    try:
        xs.append(parse(-1))
    except ValueError as error:
        print(\"ValueError\")
        print(str(error))
    total = 0
    for i in range(len(xs)):
        total += xs[i].value
    print(f\"{{len(xs)}} {{total}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "struct");
}

/// Stage 4 target: a struct local read from a typed list is a `ref` into the array, so a
/// field read does not copy the record. Safe because struct records are never written and
/// elements are never overwritten: a ref into an array replaced by growth still reads the
/// same immutable values.
#[test]
fn list_element_locals_read_in_place() {
    let source = format!(
        "{SAMPLE}
def scan(xs: list[Sample]) -> int:
    total = 0
    for i in range(len(xs)):
        item = xs[i]
        if i == 0:
            xs.append(Sample(item.timestamp, 0))
        total += item.value - item.timestamp
    return total

def main() -> None:
    xs = [Sample(i, 2 * i) for i in range(64)]
    print(f\"{{scan(xs)}} {{len(xs)}}\")
"
    );
    let (built, expected) = build_and_run(&source);
    assert_eq!(built.stdout, expected);
    built.assert_decision("Sample", "struct");
    assert!(
        built
            .stats
            .iter()
            .any(|l| l.starts_with("imre flat: ref locals ") && !l.ends_with(" 0")),
        "expected in-place element locals, stats: {:#?}",
        built.stats
    );
}
