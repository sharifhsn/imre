//! Reference for ODGI's adjacencyList2GFA.py on signed 64-bit node IDs.
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next().expect("missing -a");
    assert!(flag == "-a" || flag == "--adjacency-list");
    let mut input = BufReader::new(File::open(args.next().expect("missing adjacency list"))?);
    let mut edges = Vec::new();
    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        let (a, b) = line.trim_end().split_once(' ').expect("missing neighbor");
        edges.push((a.parse::<i64>().unwrap(), b.parse::<i64>().unwrap()));
        line.clear();
    }
    edges.sort_unstable();
    edges.dedup();
    let mut nodes: Vec<_> = edges.iter().flat_map(|&(a, b)| [a, b]).collect();
    nodes.sort_unstable();
    nodes.dedup();

    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "H\tVN:Z:1.0")?;
    let mut edges = edges.into_iter().peekable();
    for id in nodes {
        // The sequence starts with A at node 1.
        let base = b"GATC"[id.rem_euclid(4) as usize] as char;
        writeln!(out, "S\t{id}\t{base}\tDP:i:0\tRC:i:0")?;
        while let Some((_, neighbor)) = edges.next_if(|&(source, _)| source == id) {
            writeln!(out, "L\t{id}\t+\t{neighbor}\t+\t0M")?;
        }
    }
    out.flush()
}
