// Reference for SciPy's converter on Boost.Math .ipp files with one table each.
use regex::Regex;
use std::{error::Error, fs, path::Path, process::ExitCode};

fn convert() -> Result<(), Box<dyn Error>> {
    let header = Regex::new(r"const boost::array<boost::array<.*, (\d+)>, (\d+)> ([a-zA-Z_\d]+)")?;
    let comment = Regex::new(r"^\s+//")?;
    let data = Regex::new(r"^\s*/*\{*\s*SC_")?;
    let number = Regex::new(r"[+-]?\d*\.?\d+(?:[eE][+-]?\d+)?")?;
    let ignore = Regex::new(concat!(
        r"^(?:(?:hypergeometric_1F1_big_(?:double_limited|unsolved)|beta_small_data|",
        r"almost_equal|bessel_y01_prime_data|bessel_yn_prime_data|sph_bessel_prime_data|",
        r"sph_neumann_prime_data|powm1_data).ipp|ibeta_derivative_|ellint_d2?_|",
        r"jacobi_|heuman_lambda_|hypergeometric_|nct_|.*gammap1m1_|trig_)"
    ))?;
    let mut paths = fs::read_dir("boostmath/test")?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    for path in paths {
        let filename = path
            .file_name()
            .unwrap()
            .to_str()
            .ok_or("non-UTF-8 filename")?;
        let Some(stem) = filename.strip_suffix(".ipp") else {
            continue;
        };
        if ignore.is_match(filename) {
            continue;
        }
        println!("================= {} ===============", path.display());
        let dest = Path::new("scipy/special/tests/data/boost").join(format!("{stem}_ipp"));
        fs::create_dir_all(&dest)?;
        println!("{}", path.display());
        let text = fs::read_to_string(&path)?;
        let mut lines = text.lines();
        let fields = lines
            .find_map(|line| header.captures(line))
            .ok_or("missing header")?;
        let columns: usize = fields[1].parse()?;
        let expected: usize = fields[2].parse()?;
        let name = &fields[3];
        println!("d = {columns}, n = {expected}");
        let mut table = String::with_capacity(text.len());
        let mut rows = 0;
        for line in lines {
            if comment.is_match(line) {
                continue;
            }
            if !data.is_match(line) {
                break;
            }
            // Preserve the decimal spelling, including values too small for f64.
            let items = line.split(',').filter_map(|item| number.find(item));
            for (i, item) in items.enumerate() {
                if i != 0 {
                    table.push(' ');
                }
                table.push_str(item.as_str());
            }
            table.push('\n');
            rows += 1;
        }
        if rows != expected {
            return Err(format!("ValueError: parsed data: {rows}, expected {expected}").into());
        }
        println!("{name} {rows}");
        fs::write(dest.join(format!("{name}.txt")), table)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = convert() {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
