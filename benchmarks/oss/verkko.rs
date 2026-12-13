//! Reference for Verkko's select_unused_reads.py on valid GAF records.
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn lines(path: &OsStr, mut process: impl FnMut(&str) -> io::Result<()>) -> io::Result<()> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = String::new();
    while reader.read_line(&mut line)? != 0 {
        process(line.trim())?;
        line.clear();
    }
    Ok(())
}

fn nodes(path: &str) -> impl Iterator<Item = &str> {
    path.split(['<', '>', ' ']).filter(|s| !s.is_empty())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [selected, gaps, patched, original, min_quality] = args.as_slice() else {
        panic!("expected four input paths and a minimum mapping quality");
    };
    let min_quality: i32 = min_quality.to_str().unwrap().parse().unwrap();
    let mut eligible = HashSet::new();
    lines(selected, |name| {
        eligible.insert(name.to_owned());
        Ok(())
    })?;
    lines(gaps, |line| {
        eligible.remove(line.split('\t').next().unwrap());
        Ok(())
    })?;

    let mut cut = HashSet::new();
    lines(patched, |line| {
        let mut fields = line.split('\t');
        let read = fields.next().unwrap();
        for node in nodes(fields.nth(4).unwrap()) {
            if node.contains("cut") {
                cut.insert(node.split('_').next().unwrap().to_owned());
                eligible.remove(read);
            }
        }
        Ok(())
    })?;

    let mut out = BufWriter::new(io::stdout().lock());
    lines(original, |line| {
        let mut fields = line.split('\t');
        let read = fields.next().unwrap();
        let path = fields.nth(4).unwrap();
        let quality: i32 = fields.nth(5).unwrap().parse().unwrap();
        if quality >= min_quality
            && eligible.contains(read)
            && !nodes(path).any(|node| cut.contains(node))
        {
            writeln!(out, "{line}")?;
        }
        Ok(())
    })?;
    out.flush()
}
