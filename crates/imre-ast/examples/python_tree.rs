//! Machine-readable, lossless traversal for tests/ast_differential.py.
//! One value per line, including list lengths and exact float bits.
use imre_ast::python_ast::{self, Literal, Mode, Options, Value};
use std::fmt::Write as _;
use std::io::Read as _;

fn bytes(out: &mut String, tag: char, s: &[u8]) {
    out.push(tag);
    for b in s {
        write!(out, "{b:02x}").unwrap();
    }
    out.push('\n');
}

fn emit(out: &mut String, value: Value<'_>) {
    match value {
        Value::Node(n) => {
            write!(out, "n{}", n.kind().schema().name).unwrap();
            if let Some((a, b)) = n.locations() {
                write!(out, "@{},{},{},{}", a.line, a.column, b.line, b.column).unwrap();
            }
            out.push('\n');
            for (name, v) in n.fields() {
                write!(out, "{name}=").unwrap();
                emit(out, v);
            }
        }
        Value::List(l) => {
            writeln!(out, "l{}", l.len()).unwrap();
            for item in l.values() {
                emit(out, item);
            }
        }
        Value::Integer(i) => writeln!(out, "i{i}").unwrap(),
        Value::Names(..) => unreachable!("traversal visits fields, not class metadata"),
        Value::Text(s) => bytes(out, 's', s.as_bytes()),
        Value::None | Value::Literal(Literal::None) => out.push_str("-\n"),
        Value::Literal(Literal::Ellipsis) => out.push_str("...\n"),
        Value::Literal(Literal::Boolean(b)) => out.push_str(if *b { "true\n" } else { "false\n" }),
        Value::Literal(Literal::Integer(i)) => writeln!(out, "i{i}").unwrap(),
        Value::Literal(Literal::BigInteger(i)) => writeln!(out, "i{i}").unwrap(),
        Value::Literal(Literal::Float(f)) => writeln!(out, "f{:016x}", f.to_bits()).unwrap(),
        Value::Literal(Literal::Imaginary(i)) => writeln!(out, "j{:016x}", i.to_bits()).unwrap(),
        Value::Literal(Literal::Text(s)) => bytes(out, 's', s.as_bytes()),
        Value::Literal(Literal::Bytes(b)) => bytes(out, 'b', b),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = match args.next().as_deref() {
        None | Some("exec") => Mode::Exec,
        Some("eval") => Mode::Eval,
        Some("single") => Mode::Single,
        _ => panic!("expected exec, eval, or single"),
    };
    let opts = Options {
        mode,
        feature_minor: args.next().map_or(14, |s| s.parse().unwrap()),
        type_comments: args.next().is_some_and(|s| s == "1"),
    };
    let mut source = String::new();
    std::io::stdin().read_to_string(&mut source).unwrap();
    match python_ast::parse(&source, opts) {
        Err(error) => {
            eprintln!("{error:?}");
            std::process::exit(2);
        }
        Ok(arena) => {
            let mut out = String::new();
            emit(&mut out, Value::Node(arena.root()));
            print!("{out}");
        }
    }
}
