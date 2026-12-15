//! Double polynomial hashing on the ASCII sequence used in the Python job.
use std::io::{self, BufWriter, Write};

struct Prefix<const P: u64> {
    entries: Vec<(u64, u64)>,
}

impl<const P: u64> Prefix<P> {
    fn new(sequence: &[u8]) -> Self {
        let mut entries = Vec::with_capacity(sequence.len() + 1);
        let (mut hash, mut power) = (0, 1);
        entries.push((hash, power));
        for &byte in sequence {
            hash = (hash * 263 + u64::from(byte)) % P;
            power = power * 263 % P;
            entries.push((hash, power));
        }
        Self { entries }
    }

    fn slice(&self, start: usize, length: usize) -> u64 {
        let prior = self.entries[start].0 * self.entries[length].1 % P;
        (self.entries[start + length].0 + P - prior) % P
    }
}

fn main() -> io::Result<()> {
    let input = io::read_to_string(io::stdin().lock())?;
    let mut fields = input.split_ascii_whitespace();
    let sequence = fields.next().unwrap().as_bytes();
    let first = Prefix::<1_000_000_007>::new(sequence);
    let second = Prefix::<1_000_000_009>::new(sequence);
    let mut next = || fields.next().unwrap().parse::<usize>().unwrap();
    let mut out = BufWriter::new(io::stdout().lock());
    for _ in 0..next() {
        let (a, b, len) = (next(), next(), next());
        let hashes = |i| (first.slice(i, len), second.slice(i, len));
        let equal = hashes(a) == hashes(b);
        out.write_all(if equal { b"Yes\n" } else { b"No\n" })?;
    }
    out.flush()
}
