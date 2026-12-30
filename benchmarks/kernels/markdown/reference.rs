use std::{env, hint::black_box, io, time::Instant};

fn escape(s: &str, out: &mut String) {
    let mut start = 0;
    for (i, byte) in s.bytes().enumerate() {
        let entity = match byte {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        out.push_str(&s[start..i]);
        out.push_str(entity);
        start = i + 1;
    }
    out.push_str(&s[start..]);
}

fn main() {
    let text = io::read_to_string(io::stdin().lock()).unwrap();
    let tokens: Vec<_> = text.split('\0').collect();
    let rounds: usize = env::args().nth(1).unwrap().parse().unwrap();
    let mut result = String::new();
    let start = Instant::now();
    for _ in 0..rounds {
        let mut out = String::with_capacity(text.len());
        for (i, token) in black_box(&tokens).iter().enumerate() {
            if i > 0 {
                out.push('\0');
            }
            escape(token, &mut out);
        }
        result = black_box(out);
    }
    let elapsed = start.elapsed().as_nanos();
    println!("{result}\n{elapsed}");
}
