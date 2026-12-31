//! Standalone driver for differential callback tests.
#[path = "../crates/imre-runtime/src/objects/stdlib/comparator/runs.rs"]
mod order_runs;
use std::io::{self, BufRead, Write};
fn main() {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for raw in io::stdin().lock().lines() {
        let v = raw
            .unwrap()
            .split_whitespace()
            .map(|x| x.parse::<usize>().unwrap())
            .collect::<Vec<_>>();
        let reverse = v[0] != 0;
        let stop = v[1];
        let keys = &v[2..];
        let mut indices = (0..keys.len()).collect::<Vec<_>>();
        let mut trace = Vec::new();
        let result = order_runs::sort_by_less(
            &mut indices,
            reverse,
            |i, j| {
                trace.push((i, j));
                if trace.len() == stop {
                    return Err(());
                }
                Ok(keys[i] < keys[j])
            },
            || panic!("allocation failed"),
        );
        write!(out, "{} ", usize::from(result.is_err())).unwrap();
        for i in indices {
            write!(out, "{i} ").unwrap();
        }
        write!(out, "|").unwrap();
        for (i, j) in trace {
            write!(out, " {i} {j}").unwrap();
        }
        writeln!(out).unwrap();
        out.flush().unwrap();
    }
}
