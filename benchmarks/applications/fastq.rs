// Count GC bases in four-line FASTQ records.
use std::fs::File;
use std::io::{self, BufRead, BufReader};

fn main() -> io::Result<()> {
    let path = std::env::args_os().nth(1).expect("expected FASTQ path");
    let mut input = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let mut line = String::new();
    let mut row = 0;
    let mut total = 0;
    while input.read_line(&mut line)? != 0 {
        if row == 1 {
            total += line.bytes().filter(|b| matches!(b, b'G' | b'C')).count();
        }
        row = (row + 1) % 4;
        line.clear();
    }
    println!("{total}");
    Ok(())
}
