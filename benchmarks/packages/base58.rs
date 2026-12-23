//! Rust reference for the base58.b58encode consumer in cases.toml.

const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn b58encode(input: &[u8]) -> Vec<u8> {
    let zeros = input.iter().take_while(|&&b| b == 0).count();
    let mut words: Vec<u32> = input[zeros..]
        .rchunks(4)
        .map(|chunk| chunk.iter().fold(0, |n, &b| (n << 8) | u32::from(b)))
        .collect();
    let mut encoded = Vec::with_capacity(input.len() * 2);
    // Divide the whole number by 58, emitting the least significant digit first.
    while !words.is_empty() {
        let mut remainder = 0;
        for word in words.iter_mut().rev() {
            let n = (remainder << 32) | u64::from(*word);
            *word = (n / 58) as u32;
            remainder = n % 58;
        }
        encoded.push(ALPHABET[remainder as usize]);
        if words.last() == Some(&0) {
            words.pop();
        }
    }
    encoded.resize(encoded.len() + zeros, ALPHABET[0]);
    encoded.reverse();
    encoded
}

fn main() -> std::io::Result<()> {
    for value in [
        b"".as_slice(),
        b"\0\0\0",
        b"\0\0\xff",
        b"hello world",
        &[0xff; 32],
    ] {
        println!("b'{}'", std::str::from_utf8(&b58encode(value)).unwrap());
    }
    let data = std::fs::read("input.bin")?;
    let mut total = 0;
    for chunk in data.chunks(16) {
        let encoded = b58encode(chunk);
        total += encoded.len() + usize::from(*encoded.last().unwrap());
    }
    println!("{total}");
    Ok(())
}
