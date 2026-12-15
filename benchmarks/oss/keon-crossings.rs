use std::env;
use std::fs;

fn update(counts: &mut [i64], dest: usize, delta: i64) {
    let mut i = dest + 1;
    while i < counts.len() {
        counts[i] += delta;
        i += i & i.wrapping_neg();
    }
}

fn main() {
    let mut edges = Vec::new();
    let mut last = 0;
    for line in fs::read_to_string(env::args_os().nth(1).unwrap())
        .unwrap()
        .lines()
    {
        let (a, b) = line.split_once(' ').unwrap();
        let source: usize = a.parse().unwrap();
        let dest: usize = b.parse().unwrap();
        edges.push((source, dest));
        last = last.max(dest);
    }
    edges.sort_unstable();

    let mut freq = vec![0; last + 1];
    for &(_, dest) in &edges {
        freq[dest] += 1;
    }
    let mut counts = vec![0; last + 2];
    for (dest, n) in freq.into_iter().enumerate() {
        update(&mut counts, dest, n);
    }
    let mut crossings = 0;
    for (_, dest) in edges {
        // One-based tree. Prefix ending at dest excludes equal IDs.
        let mut i = dest;
        while i > 0 {
            crossings += counts[i];
            i &= i - 1;
        }
        update(&mut counts, dest, -1);
    }
    println!("{crossings}");
}
