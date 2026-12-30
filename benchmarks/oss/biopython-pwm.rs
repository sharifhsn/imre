use std::ffi::c_char;
use std::{env, fs};

unsafe extern "C" {
    static biopython_score: unsafe extern "C" fn(*const c_char, isize, *mut f64, isize, *mut f32);
}

fn main() {
    let mut args = env::args().skip(1);
    let filter = match args.next().as_deref() {
        Some("scan") => false,
        Some("filter") => true,
        _ => panic!("expected scan or filter"),
    };
    let sequence = fs::read(args.next().unwrap()).unwrap();
    let passes: usize = args.next().unwrap().parse().unwrap();
    let mut matrix: Vec<f64> = fs::read_to_string("matrix")
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    let width = matrix.len() / 4;
    assert!(matrix.len() % 4 == 0 && (1..=sequence.len() + 1).contains(&width));
    let mut scores = vec![0f32; sequence.len() + 1 - width];
    let mut hits = Vec::new();
    let mut total = 0;
    for _ in 0..passes {
        // SAFETY: The matrix has four columns, and scores has one slot for
        // each full window in sequence. The three disjoint, aligned buffers
        // remain live and stationary until the C function returns.
        unsafe {
            biopython_score(
                sequence.as_ptr().cast(),
                width.try_into().unwrap(),
                matrix.as_mut_ptr(),
                scores.len().try_into().unwrap(),
                scores.as_mut_ptr(),
            );
        }
        if filter {
            hits.clear();
            hits.extend((0..scores.len()).filter(|&i| scores[i] >= 0.0));
            total += hits.len();
        }
    }
    assert_eq!(total, hits.len() * passes);
    for hit in hits {
        println!("{hit}");
    }
    let bytes: Vec<_> = scores.into_iter().flat_map(f32::to_ne_bytes).collect();
    fs::write("scores", bytes).unwrap();
}
