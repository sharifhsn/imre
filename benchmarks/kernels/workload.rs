use std::cell::Cell;
use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

thread_local! {
    static TOTAL: Cell<u64> = const { Cell::new(0) };
}

fn account(delta: u64) {
    TOTAL.set(TOTAL.get() + delta);
}

fn global_counter(seed: usize, rounds: usize) -> u64 {
    TOTAL.set(seed as u64);
    for i in 0..rounds {
        account((i % 7) as u64);
    }
    TOTAL.get()
}

fn long_keys(width: usize, rounds: usize) -> u64 {
    let prefix = "x".repeat(width - 1);
    let keys: Vec<_> = (0..8).map(|i| format!("{prefix}{i}")).collect();
    let mut counts: HashMap<_, u64> = keys.iter().map(|k| (k.as_str(), 0)).collect();
    for _ in 0..rounds {
        for key in &keys {
            *counts.get_mut(key.as_str()).unwrap() += 1;
        }
    }
    counts.values().sum()
}

fn frequency(size: usize, rounds: usize) -> u64 {
    let words: Vec<_> = (0..size).map(|i| format!("word{}", i % 101)).collect();
    let mut counts = HashMap::<&str, u64>::new();
    for _ in 0..rounds {
        for word in &words {
            *counts.entry(word.as_str()).or_default() += 1;
        }
    }
    counts.values().map(|count| count * count).sum()
}

fn frequency_unique(size: usize, rounds: usize) -> u64 {
    let words: Vec<_> = (0..size).map(|i| format!("東京/{i}")).collect();
    let mut counts = HashMap::<&str, u64>::new();
    for step in 0..rounds {
        let delta = 1 + (step % 7) as u64;
        for word in &words {
            *counts.entry(word.as_str()).or_default() += delta;
        }
    }
    counts.values().map(|count| count * count).sum()
}

fn frequency_fresh(size: usize) -> u64 {
    let mut counts = HashMap::<String, u64>::new();
    for i in 0..size {
        let word = format!("東京/{}", i % 4093);
        *counts.entry(word).or_default() += 1;
    }
    counts.values().map(|count| count * count).sum()
}

fn populate(size: usize) -> u64 {
    let mut items = HashMap::new();
    for i in 0..size {
        items.insert(i, i as u64);
    }
    items.values().sum()
}

fn populate_comp(size: usize) -> u64 {
    let items: HashMap<_, _> = (0..size).map(|i| (i, i as u64)).collect();
    items.values().sum()
}

fn window(size: usize, rounds: usize) -> u64 {
    let key = |i: usize| (i ^ 85) as i64 - 32768;
    let mut items: HashMap<_, _> = (0..size).map(|i| (key(i), i as u64)).collect();
    for i in 0..rounds {
        let value = items.remove(&key(i)).unwrap();
        items.insert(key(i + size), value + 1);
    }
    items.values().sum()
}

fn churn(size: usize, rounds: usize) -> u64 {
    let mut items: HashMap<_, _> = (0..size).map(|i| (i, i as u64)).collect();
    for i in 4..size {
        items.remove(&i);
    }
    for i in 0..rounds {
        let value = items.remove(&i).unwrap();
        items.insert(i + 4, value + 1);
    }
    items.values().sum()
}

fn mixed_mutation(size: usize, rounds: usize) -> u64 {
    let key = |i: usize| ((i * 31) ^ 85) as i64 - 65536;
    let mut items: HashMap<_, _> = (0..size).map(|i| (key(i), i as u64)).collect();
    for i in 0..rounds {
        let k = key((i * 4325) & (size - 1));
        if i % 3 == 0 {
            *items.get_mut(&k).unwrap() += 1 + (i & 7) as u64;
        } else {
            let value = items.remove(&k).unwrap();
            items.insert(k, value + 1);
        }
    }
    items.values().map(|value| value * value).sum()
}

fn sparse_edits(size: usize, rounds: usize) -> u64 {
    let mut items: HashMap<_, _> = (0..size).map(|i| (i as i64, i as u64)).collect();
    for i in 0..rounds {
        let k = ((i * 4325) & (size - 1)) as i64;
        let value = items.remove(&k).unwrap();
        items.insert(-k - 1, value + 1);
    }
    items.values().sum()
}

fn histogram(size: usize, rounds: usize) -> u64 {
    let mut bins = vec![0u64; size];
    let indices: Vec<_> = (0..4093).map(|i| (i * 31) % size).collect();
    for _ in 0..rounds {
        for &index in &indices {
            bins[index] += 1;
        }
    }
    bins.iter()
        .enumerate()
        .map(|(i, count)| (i as u64 + 1) * count)
        .sum()
}

fn indexed(size: usize, rounds: usize) -> u64 {
    let text = "aé漢🙂".repeat(size / 4);
    let chars: Vec<_> = text.chars().collect();
    let mut total = 0;
    for _ in 0..rounds {
        for i in 0..size {
            total += chars[i] as u64;
        }
    }
    total
}

fn iterated(size: usize, rounds: usize) -> u64 {
    let text = "aé漢🙂".repeat(size / 4);
    let mut total = 0;
    for _ in 0..rounds {
        for c in text.chars() {
            total += c as u64;
        }
    }
    total
}

fn count(size: usize, rounds: usize) -> u64 {
    let text = "xé漢🙂".repeat(size / 4);
    let mut total = 0;
    for _ in 0..rounds {
        total += text.chars().filter(|&c| c == 'x').count() as u64;
    }
    total
}

fn prefix(name: &str, size: usize, rounds: usize) -> u64 {
    let mut total = 0;
    if name == "prefix_skipped" {
        let (a, b) = ("🙂".repeat(size), "界".repeat(size));
        let selected = vec![false; size];
        for _ in 0..rounds {
            let selected = black_box(selected.as_slice());
            let diff = (0..size).find(|&i| selected[i] && a.chars().nth(i) != b.chars().nth(i));
            total += diff.unwrap_or(size);
        }
        return total as u64;
    }

    let (a, b) = match name {
        "prefix_direct" | "prefix_named" => {
            let common = "Aé界🙂".repeat(size / 4);
            (format!("{common}x"), format!("{common}y"))
        }
        "prefix_early" => {
            let suffix = "Aé界🙂".repeat(size / 4);
            (format!("ax{suffix}"), format!("ay{suffix}"))
        }
        "prefix_short" => {
            let path = "src/".repeat(size / 4);
            (format!("{path}a.py"), format!("{path}b.py"))
        }
        "prefix_empty" => (String::new(), String::from("🙂")),
        _ => panic!("unknown workload {name}"),
    };
    for _ in 0..rounds {
        let (a, b) = black_box((a.as_str(), b.as_str()));
        total += a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    }
    total as u64
}

fn masked(seed: usize, rounds: usize) -> u64 {
    let mut state = seed as u32;
    for _ in 0..rounds {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    }
    state as u64
}

fn masked_xor(seed: usize, rounds: usize) -> u64 {
    let mut state = seed as u64;
    for _ in 0..rounds {
        let factor = state.wrapping_mul(4).wrapping_add(1);
        state = (state.wrapping_mul(factor).wrapping_add(1) ^ 0x5A5A5A58) & 0xFFFFFFFFFFFF;
    }
    state
}

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap();
    let size = args.next().unwrap().parse().unwrap();
    let rounds = args.next().unwrap().parse().unwrap();
    let start = Instant::now();
    let result = match name.as_str() {
        "long_keys" => long_keys(size, rounds),
        "frequency" => frequency(size, rounds),
        "frequency_unique" => frequency_unique(size, rounds),
        "frequency_fresh" | "frequency_fresh_split" => frequency_fresh(size),
        "populate" | "populate_temp" | "populate_helper" | "populate_while" => populate(size),
        "populate_comp" => populate_comp(size),
        "window" => window(size, rounds),
        "churn" => churn(size, rounds),
        "mixed_mutation" => mixed_mutation(size, rounds),
        "global_counter" => global_counter(size, rounds),
        "sparse_edits" => sparse_edits(size, rounds),
        "histogram" => histogram(size, rounds),
        "indexed" | "indexed_len" => indexed(size, rounds),
        "iterated" => iterated(size, rounds),
        "count_indexed" | "count_iterated" => count(size, rounds),
        name if name.starts_with("prefix_") => prefix(name, size, rounds),
        "masked" | "masked_commuted" => masked(size, rounds),
        "masked_xor" | "masked_xor_split" => masked_xor(size, rounds),
        "startup" => 0,
        _ => panic!("unknown workload {name}"),
    };
    black_box(result);
    let elapsed = start.elapsed().as_nanos();
    println!("{result}\n{elapsed}");
    if args.next().is_some() {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let peak = status.lines().find(|s| s.starts_with("VmHWM:")).unwrap();
        println!("{peak}");
    }
}
