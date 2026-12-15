//! Merge extension facts using insertion-ordered objects, as in Bazel's lockfiles.
use serde_json::{Map, Value};
use std::fs;
use std::io::{BufWriter, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let paths: Vec<_> = std::env::args_os().skip(1).collect();
    let mut generated: Map<String, Value> = serde_json::from_slice(&fs::read(&paths[0])?)?;
    let mut checked: Map<String, Value> = serde_json::from_slice(&fs::read(&paths[1])?)?;
    for key in ["facts", "factsVersions"] {
        if let Some(value) = checked.remove(key).filter(|v| !v.is_null()) {
            generated.insert(key.to_owned(), value);
        }
    }
    let mut out = BufWriter::new(fs::File::create(&paths[2])?);
    serde_json::to_writer_pretty(&mut out, &generated)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
