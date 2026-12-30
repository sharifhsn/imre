//! Compute Weblate IDs and raw byte hashes with the same C object as both extensions.
use std::fs;
use std::io;

unsafe extern "C" {
    fn siphash(key: *const u8, text: *const u8, len: usize) -> u64;
}

fn raw_hash(text: &[u8]) -> u64 {
    // SAFETY: the key is 16 bytes. siphash only reads the slices during this call.
    let key: &[u8; 16] = b"Weblate Sip Hash";
    unsafe { siphash(key.as_ptr(), text.as_ptr(), text.len()) }
}

fn calculate_hash(text: &str) -> [u8; 8] {
    let raw = raw_hash(text.as_bytes());
    // Weblate subtracts 2**63 to fit the signed database field.
    (raw ^ (1 << 63)).to_le_bytes()
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let data = fs::read(&args[2])?;
    let passes: usize = args[3].parse().unwrap();
    let mut ids = Vec::new();
    if mode == "bulk" {
        for _ in 0..passes {
            ids.clear();
            ids.push(raw_hash(&data).to_le_bytes());
        }
    } else if mode == "fresh-bytes" {
        for _ in 0..passes {
            ids.clear();
            let fields = data.split(|&byte| byte == 0);
            ids.extend(fields.map(|field| raw_hash(field).to_le_bytes()));
        }
    } else if mode == "fresh" {
        for _ in 0..passes {
            ids.clear();
            // Keep UTF-8 validation inside the loop even though data is unchanged.
            let text = str::from_utf8(std::hint::black_box(&data)).unwrap();
            ids.extend(text.split('\0').map(calculate_hash));
        }
    } else {
        let fields: Vec<_> = str::from_utf8(&data).unwrap().split('\0').collect();
        let mut joined = String::new();
        for _ in 0..passes {
            ids.clear();
            match mode {
                "single" => ids.extend(fields.iter().map(|text| calculate_hash(text))),
                "raw" => ids.extend(
                    fields
                        .iter()
                        .map(|text| raw_hash(text.as_bytes()).to_le_bytes()),
                ),
                "content" => {
                    for pair in fields.chunks_exact(2) {
                        joined.clear();
                        joined.push_str(pair[0]);
                        joined.push_str(pair[1]);
                        ids.push(calculate_hash(&joined));
                    }
                }
                _ => panic!("unknown mode {mode}"),
            }
        }
    }
    fs::write("ids", ids.as_flattened())
}
