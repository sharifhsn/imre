//! Reference for UCSC's toBed12 on valid linked features with i64 coordinates.
use std::io::{self, BufRead, BufWriter, Write};

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
    let mut line = String::new();
    let number = |s: &str| s.parse::<i64>().unwrap();
    while input.read_line(&mut line)? != 0 {
        let mut fields = line.trim_end_matches(['\r', '\n']).split('\t');
        let [chrom, start, end, name, score, strand, count, starts, sizes] =
            std::array::from_fn(|_| fields.next().unwrap());
        let [start, end, count] = [start, end, count].map(number);
        write!(
            output,
            "{chrom}\t{start}\t{end}\t{name}\t{score}\t{strand}\t{start}\t{end}\t0\t{count}"
        )?;
        for (values, offset) in [(sizes, 0), (starts, start)] {
            write!(output, "\t")?;
            for block in values.trim_end_matches(',').split(',') {
                write!(output, "{},", number(block) - offset)?;
            }
        }
        writeln!(output)?;
        line.clear();
    }
    output.flush()
}
