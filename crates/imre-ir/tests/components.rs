use imre_ir::components;

#[test]
fn four_vertex_graphs_match_transitive_closure_and_dependency_order() {
    // Every labelled directed graph on four vertices, including self
    // edges. Mutual reachability is an independent oracle for membership.
    for bits in 0..=u16::MAX {
        let mut reach = std::array::from_fn::<_, 4, _>(|v| (bits >> (4 * v)) & 15 | (1 << v));
        for k in 0..4 {
            for v in 0..4 {
                if reach[v] & (1 << k) != 0 {
                    reach[v] |= reach[k];
                }
            }
        }
        let mut order = 0;
        let mut group = [None; 4];
        components(
            4,
            0..4,
            |v| v,
            |v| (0..4).filter(move |&w| bits & (1 << (4 * v + w)) != 0),
            |members| {
                assert!(!members.is_empty());
                for &v in members {
                    assert!(group[v].replace(order).is_none());
                }
                order += 1;
            },
        );
        for v in 0..4 {
            let i = group[v].unwrap();
            for w in 0..4 {
                if reach[v] & (1 << w) != 0 {
                    let j = group[w].unwrap();
                    assert!(i >= j);
                    assert_eq!(
                        i == j,
                        reach[w] & (1 << v) != 0,
                        "graph {bits:04x}, {v}, {w}"
                    );
                }
            }
        }
    }
}

#[test]
fn deep_dependency_chain_ends_in_a_cycle_and_skips_unreachable_nodes() {
    let mut n = 0;
    components(
        100_001,
        [0usize, 10].into_iter(),
        |v| v,
        |v| std::iter::once(if v == 99_999 { 50_000 } else { v + 1 }),
        |members| {
            if n == 0 {
                assert_eq!(members.len(), 50_000)
            } else {
                assert_eq!(members, &[50_000 - n])
            }
            n += 1;
        },
    );
    assert_eq!(n, 50_001);
}
