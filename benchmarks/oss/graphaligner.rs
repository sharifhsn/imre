//! Reference for GraphAligner's gfa_string_to_int.py on valid GFA records.
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut input = BufReader::new(File::open(args.next().expect("missing graph"))?);
    let mut graph = BufWriter::new(File::create(args.next().expect("missing output"))?);
    let mut mapping = BufWriter::new(File::create(args.next().expect("missing mapping"))?);
    let mut ids = HashMap::new();
    let mut number = |name: &str| -> io::Result<usize> {
        if let Some(&id) = ids.get(name) {
            return Ok(id);
        }
        let id = ids.len() + 1;
        ids.insert(name.to_owned(), id);
        // IDs increase in first-seen order, so this emits the sorted mapping.
        writeln!(mapping, "{name}")?;
        Ok(id)
    };

    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        let row = line.trim();
        if let Some(segment) = row.strip_prefix("S\t") {
            let (name, rest) = segment.split_once('\t').unwrap();
            writeln!(graph, "S\t{}\t{rest}", number(name)?)?;
        } else if let Some(link) = row.strip_prefix("L\t") {
            let mut parts = link.splitn(4, '\t');
            let from = number(parts.next().unwrap())?;
            let orientation = parts.next().unwrap();
            let to = number(parts.next().unwrap())?;
            let rest = parts.next().unwrap();
            writeln!(graph, "L\t{from}\t{orientation}\t{to}\t{rest}")?;
        }
        line.clear();
    }
    graph.flush()?;
    mapping.flush()
}
