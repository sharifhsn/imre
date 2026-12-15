//! Running maximum component weight for one-based links and nonnegative weights.
use std::io::{self, BufRead, Write};

fn values(line: &str) -> impl Iterator<Item = usize> {
    line.split_ascii_whitespace().map(|n| n.parse().unwrap())
}

fn pair(input: &mut impl BufRead, line: &mut String) -> io::Result<(usize, usize)> {
    line.clear();
    input.read_line(line)?;
    let mut fields = values(line);
    Ok((fields.next().unwrap(), fields.next().unwrap()))
}

fn root(parents: &mut [usize], mut node: usize) -> usize {
    while node != parents[node] {
        parents[node] = parents[parents[node]];
        node = parents[node];
    }
    node
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    let (count, queries) = pair(&mut input, &mut line)?;
    line.clear();
    input.read_line(&mut line)?;
    let mut weights: Vec<_> = values(&line).collect();
    assert_eq!(weights.len(), count);
    let mut largest = *weights.iter().max().unwrap();
    let mut parents: Vec<_> = (0..count).collect();
    let mut rank = vec![0u8; count];
    let mut out = io::stdout().lock();
    for _ in 0..queries {
        let (dst, src) = pair(&mut input, &mut line)?;
        let mut a = root(&mut parents, dst - 1);
        let mut b = root(&mut parents, src - 1);
        if a != b {
            if rank[a] < rank[b] {
                std::mem::swap(&mut a, &mut b);
            }
            if rank[a] == rank[b] {
                rank[a] += 1;
            }
            parents[b] = a;
            weights[a] += weights[b];
            largest = largest.max(weights[a]);
        }
        writeln!(out, "{largest}")?;
        // Match input(), which flushes stdout before reading the next query.
        out.flush()?;
    }
    Ok(())
}
