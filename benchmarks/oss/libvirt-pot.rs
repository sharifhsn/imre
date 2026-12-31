//! Check the same UTF-8 template lines and capture groups as libvirt's check-pot.py.
use regex::Regex;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::process::ExitCode;

fn main() -> io::Result<ExitCode> {
    let path = std::env::args_os().nth(1).unwrap();
    let mut input = BufReader::new(File::open(path)?);
    let pattern = Regex::new(r#"^(msgid )?"(.*%[^%$ ]*[a-zA-Z].*)""#).unwrap();
    let mut line = String::new();
    let mut files = Vec::new();
    let mut msgs = Vec::new();
    let mut c_format = false;
    let mut failed = 0;
    while input.read_line(&mut line)? != 0 {
        if line.starts_with("msgstr ") {
            if !msgs.is_empty() {
                println!("{}", files.join("\n"));
                for msg in &msgs {
                    println!("  {msg}");
                }
                failed += 1;
            }
            files.clear();
            msgs.clear();
            c_format = false;
        } else if let Some(names) = line.strip_prefix("#: ") {
            files.extend(names.split_whitespace().map(str::to_owned));
        } else if line.starts_with("#,") {
            c_format = line.contains(" c-format");
        } else if c_format && let Some(m) = pattern.captures(&line) {
            msgs.push(m[2].to_owned());
        }
        line.clear();
    }

    if failed > 0 {
        eprintln!("Found {failed} messages without permutable format strings!");
        Ok(ExitCode::FAILURE)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}
