use serde::Deserialize;
use std::borrow::Cow;
use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader};

#[derive(Deserialize)]
struct Diagnostic<'a> {
    #[serde(borrow)]
    severity: Cow<'a, str>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let file = File::open(std::env::args_os().nth(1).ok_or("expected input path")?)?;
    let mut input = BufReader::with_capacity(64 * 1024, file);
    let mut line = String::new();
    let mut count = 0u64;
    while input.read_line(&mut line)? != 0 {
        let row: Diagnostic = serde_json::from_str(&line)?;
        count += u64::from(row.severity == "major");
        line.clear();
    }
    println!("{count}");
    Ok(())
}
