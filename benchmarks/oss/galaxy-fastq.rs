//! Reference for Galaxy's tabular_to_fastq with positive column numbers.
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let columns = [3, 4, 5].map(|i| args[i].parse::<usize>().unwrap() - 1);
    let mut input = BufReader::new(File::open(&args[1])?);
    let mut output = BufWriter::new(File::create(&args[2])?);
    let mut line = String::new();
    let mut count = 0_usize;
    let mut empty = true;
    while input.read_line(&mut line)? != 0 {
        empty = false;
        let mut row = [None; 3];
        for (i, field) in line.trim_end_matches(['\r', '\n']).split('\t').enumerate() {
            for (slot, col) in row.iter_mut().zip(columns) {
                if col == i {
                    *slot = Some(field);
                }
            }
        }
        if let [Some(id), Some(seq), Some(qual)] = row {
            writeln!(output, "@{id}\n{seq}\n+\n{qual}")?;
            count += 1;
        }
        line.clear();
    }
    output.flush()?;
    if empty {
        println!("Input was empty.");
    } else {
        println!(
            "{count} tabular lines were written as FASTQ reads. Be sure to use the FASTQ Groomer tool on this output before further analysis."
        );
    }
    Ok(())
}
