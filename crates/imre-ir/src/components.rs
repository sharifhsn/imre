//! Strong components over compact IDs. Callers own the adjacency lists.
//! An iterative Tarjan traversal needs no reverse graph, no Rust call
//! stack proportional to input depth, and no allocation per component.

/// Visit reachable components in dependency order. The index of each
/// reachable node must be unique and below `len`. The visitor may borrow
/// the stack suffix for the duration of the callback.
pub fn components<N: Copy, I: Iterator<Item = N>>(
    len: usize,
    roots: impl Iterator<Item = N>,
    index: fn(N) -> usize,
    edges: impl Fn(N) -> I,
    mut emit: impl FnMut(&[N]),
) {
    const UNSEEN: usize = usize::MAX;
    const DONE: usize = usize::MAX - 1;
    let mut rank = vec![UNSEEN; len];
    let mut pending = Vec::new();
    let mut calls = Vec::new();
    let mut counter = 0;
    for start in roots {
        if rank[index(start)] != UNSEEN {
            continue;
        }
        let mut enter = Some(start);
        loop {
            if let Some(v) = enter.take() {
                rank[index(v)] = counter;
                pending.push(v);
                calls.push((v, counter, edges(v)));
                counter += 1;
            }
            let Some((_, low, children)) = calls.last_mut() else {
                break;
            };
            if let Some(child) = children.next() {
                let r = rank[index(child)];
                if r == UNSEEN {
                    enter = Some(child);
                } else {
                    // DONE exceeds every active rank.
                    *low = (*low).min(r);
                }
                continue;
            }
            let (v, low, _) = calls.pop().unwrap();
            if low == rank[index(v)] {
                let first = pending.iter().rposition(|&w| index(w) == index(v)).unwrap();
                emit(&pending[first..]);
                for w in pending.drain(first..) {
                    rank[index(w)] = DONE;
                }
            } else if let Some((_, parent, _)) = calls.last_mut() {
                *parent = (*parent).min(low);
            }
        }
    }
}
