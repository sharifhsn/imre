//! Reference for Verkko's select_unused_reads.py on well-formed GAF rows.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn nodes(path: &str) -> impl Iterator<Item = &str> {
    path.split(['<', '>']).filter(|node| !node.is_empty())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let min_quality: u8 = args[5].parse().unwrap();
    let selected = fs::read_to_string(&args[1])?;
    let mut eligible: HashSet<_> = selected.lines().map(str::trim).collect();
    for row in fs::read_to_string(&args[2])?.lines() {
        eligible.remove(row.trim().split('\t').next().unwrap());
    }

    let patched = fs::read_to_string(&args[3])?;
    let mut cut_nodes = HashSet::new();
    for row in patched.lines() {
        let mut fields = row.trim().split('\t');
        let read = fields.next().unwrap();
        let path = fields.nth(4).unwrap();
        for node in nodes(path).filter(|name| name.contains("cut")) {
            cut_nodes.insert(node.split('_').next().unwrap());
            eligible.remove(read);
        }
    }

    let mut input = BufReader::new(File::open(&args[4])?);
    let mut out = BufWriter::new(io::stdout().lock());
    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        let row = line.trim();
        let mut fields = row.split('\t');
        let read = fields.next().unwrap();
        let path = fields.nth(4).unwrap();
        let quality: u8 = fields.nth(5).unwrap().parse().unwrap();
        if quality >= min_quality
            && eligible.contains(read)
            && !nodes(path).any(|node| cut_nodes.contains(node))
        {
            writeln!(out, "{row}")?;
        }
        line.clear();
    }
    out.flush()
}
