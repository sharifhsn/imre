//! Verkko's calculate_coverage.py on GFA segments and oriented GAF walks.
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufWriter, Write};

struct Segment<'a> {
    name: &'a str,
    length: i64,
    coverage: f64,
}

fn main() -> io::Result<()> {
    let graph = fs::read_to_string(std::env::args_os().nth(1).unwrap())?;
    let mut index = HashMap::new();
    let mut nodes = Vec::new();
    for line in graph.lines().filter(|line| line.starts_with('S')) {
        let mut fields = line.trim().split('\t');
        let name = fields.nth(1).unwrap();
        let length = fields.next().unwrap().chars().count() as i64;
        let id = *index.entry(name).or_insert(nodes.len());
        if id == nodes.len() {
            nodes.push(Segment {
                name,
                length,
                coverage: 0.0,
            });
        } else {
            nodes[id].length = length;
        }
    }

    let mut input = io::stdin().lock();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let mut fields = line.trim().split('\t').skip(5);
        let [Some(path), Some(size), Some(start), Some(end), Some(_)] =
            std::array::from_fn(|_| fields.next())
        else {
            continue;
        };
        let size: i64 = size.parse().unwrap();
        let start: i64 = start.parse().unwrap();
        let end: i64 = end.parse().unwrap();
        let mut walk = path.strip_prefix(['<', '>']).unwrap().split(['<', '>']);
        let first = walk.next().unwrap();
        let Some(last) = walk.next_back() else {
            nodes[index[first]].coverage += (end - start) as f64 / size as f64;
            continue;
        };
        // Interior gaps are allowed. Keep Verkko's addition order when a node repeats.
        for name in walk {
            if let Some(&id) = index.get(name) {
                nodes[id].coverage += 1.0;
            }
        }
        for (name, clip) in [(first, start), (last, size - end)] {
            let node = &mut nodes[index[name]];
            node.coverage += (node.length - clip) as f64 / node.length as f64;
        }
    }

    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "node\tcoverage\tlength")?;
    for node in nodes {
        writeln!(out, "{}\t{:?}\t{}", node.name, node.coverage, node.length)?;
    }
    out.flush()
}
