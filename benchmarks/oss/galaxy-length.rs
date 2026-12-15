//! Reference for Galaxy's fasta_compute_length on well-formed FASTA.
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let limit: usize = args[3].parse().unwrap();
    let mut input = BufReader::new(File::open(&args[1])?);
    let mut output = BufWriter::new(File::create(&args[2])?);
    let mut line = String::new();
    let mut first = true;
    let mut length = 0;
    while input.read_line(&mut line)? != 0 {
        let text = line.trim();
        if let Some(mut title) = text.strip_prefix('>') {
            if !first {
                writeln!(output, "{length}")?;
            }
            first = false;
            length = 0;
            if args[4] == "id_only" {
                title = title.split(char::is_whitespace).next().unwrap();
            }
            if limit != 0
                && let Some((end, _)) = title.char_indices().nth(limit)
            {
                title = &title[..end];
            }
            write!(output, "{title}\t")?;
        } else if !text.starts_with('#') {
            length += text.chars().count();
        }
        line.clear();
    }
    writeln!(output, "{length}")?;
    output.flush()
}
