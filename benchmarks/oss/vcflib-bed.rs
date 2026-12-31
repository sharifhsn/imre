//! Reference for vcf2bed.py on the two valid upstream VCF files.
use std::io::{self, BufRead, BufWriter, Write};

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let chrom = fields.next().expect("CHROM");
        let pos: i64 = fields.next().expect("POS").parse().expect("integer POS");
        let name = fields.next().expect("ID");
        let allele = fields.next().expect("REF");
        let span = i64::try_from(allele.chars().count()).expect("allele length overflow");
        let start = pos.checked_sub(1).expect("start overflow");
        let end = start.checked_add(span).expect("end overflow");
        writeln!(output, "{chrom}\t{start}\t{end}\t{name}")?;
    }
    output.flush()
}
