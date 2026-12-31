//! Rust reference for the fnvhash.fnv1a_32 consumer in cases.toml.

fn fnv1a_32(data: &[u8], seed: u32) -> u32 {
    data.iter().fold(seed, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    })
}

fn main() -> std::io::Result<()> {
    println!("{}", fnv1a_32(b"hello world", 0x811c9dc5));
    println!("{}", fnv1a_32(b"", 0));
    println!("{}", fnv1a_32(b"\x00\xff\x80", u32::MAX));

    let data = std::fs::read("input.bin")?;
    let mut seed = 0x12345678;
    for _ in 0..32 {
        seed = fnv1a_32(&data, seed);
    }
    println!("{seed}");
    Ok(())
}
