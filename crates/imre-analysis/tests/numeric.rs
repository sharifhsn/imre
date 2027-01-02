use imre_analysis::*;
use imre_ir::*;

const PY: Policy = Policy {
    integers: Integers::Python,
};
const WRAP: Policy = Policy {
    integers: Integers::Wrap64,
};

#[test]
fn partial_word_operations_do_not_lose_python_edges() {
    use Binary::*;
    for p in [PY, WRAP] {
        for (x, y, q, r) in [
            (-7, 3, -3, 2),
            (7, -3, -3, -2),
            (-7, -3, 2, -1),
            (7, 3, 2, 1),
        ] {
            assert_eq!(eval_integer(FloorDiv, x, y, p), Some(q));
            assert_eq!(eval_integer(Rem, x, y, p), Some(r));
        }
        assert_eq!(eval_integer(Rem, i64::MIN, -1, p), Some(0));
        for op in [Rem, FloorDiv] {
            assert_eq!(eval_integer(op, 4, 0, p), None);
        }
        for op in [Shl, Shr] {
            assert_eq!(eval_integer(op, 4, -1, p), None);
        }
        assert_eq!(eval_integer(Shr, -7, i64::MAX, p), Some(-1));
        assert_eq!(eval_integer(Pow, 2, -2, p), None);
        assert_eq!(eval_integer(Pow, -1, i64::MAX, p), Some(-1));
    }
    for (op, x, y, z) in [
        (FloorDiv, i64::MIN, -1, i64::MIN),
        (Pow, 2, 64, 0),
        (Shl, -1, 64, 0),
        (Add, i64::MAX, 1, i64::MIN),
        (Sub, i64::MIN, 1, i64::MAX),
        (Mul, i64::MAX, 2, -2),
    ] {
        assert_eq!(eval_integer(op, x, y, PY), None);
        assert_eq!(eval_integer(op, x, y, WRAP), Some(z));
    }
    assert_eq!(literal_word("0xFFFF_FFFF_FFFF_FFFF", WRAP), Some(-1));
    assert_eq!(literal_word("0xFFFF_FFFF_FFFF_FFFF", PY), None);
    assert_eq!(literal_word("18446744073709551616003", WRAP), Some(3));
}

#[test]
fn transfer_encloses_all_small_operand_pairs() {
    use Binary::*;
    for p in [PY, WRAP] {
        for a in -6..=6 {
            for b in -6..=6 {
                for op in [Add, Sub, Mul, FloorDiv, Rem, Pow, And, Or, Xor, Shl, Shr] {
                    let aa = Interval::new(a, a + 3);
                    let bb = Interval::new(b, b + 3);
                    let result = aa.binary(op, bb, p);
                    for x in a..=a + 3 {
                        for y in b..=b + 3 {
                            if let Some(z) = eval_integer(op, x, y, p) {
                                assert!(
                                    !result.excludes(z),
                                    "{x} {op:?} {y} = {z} outside {result:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn widening_is_sticky_and_preserves_independent_information() {
    let mut x = Fact::int(Interval::point(3));
    assert!(x.join(&Fact::int(Interval::point(5)), true, false));
    assert_eq!(
        x.interval,
        Interval {
            min: Some(3),
            max: None
        }
    );
    x.join(&Fact::of(Kind::None), false, false);
    assert_eq!(x.without(Kind::None).interval.min, Some(3));
    let mut s = Choices::Empty;
    for n in 0..18 {
        s.join(&Choices::One(n));
    }
    assert_eq!(s, Choices::Unknown);
    assert!(!s.join(&Choices::One(0)));
    assert_eq!(s, Choices::Unknown);
}

#[test]
fn conditional_intervals_enclose_true_and_false_edges() {
    use Compare::*;
    let low = Interval {
        min: None,
        max: Some(4),
    };
    let high = Interval {
        min: Some(-3),
        max: None,
    };
    let domains = [
        Interval::ALL,
        Interval::WORD,
        Interval::point(1),
        Interval::new(1, 5),
        low,
        high,
    ];
    for a in domains {
        for b in domains {
            for op in [Lt, Le, Gt, Ge, Eq, Ne] {
                for x in (-8..=8).filter(|&x| !a.excludes(x)) {
                    for y in (-8..=8).filter(|&y| !b.excludes(y)) {
                        let taken = Interval::point(x).compare(op, Interval::point(y)).unwrap();
                        let bound = a.constrained(op, taken, b).unwrap();
                        assert!(!bound.excludes(x), "{a:?} {op:?} {b:?}, {taken}, {x}, {y}");
                    }
                }
            }
        }
    }
    for (op, n) in [(Lt, i64::MIN), (Gt, i64::MAX)] {
        assert_eq!(
            Interval::ALL.constrained(op, true, Interval::point(n)),
            Some(Interval::ALL)
        );
    }
}

#[test]
fn signed_truncation_domain_respects_binary64_rounding() {
    let edge = -(i64::MIN as f64);
    for x in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        edge,
        edge.next_up(),
        (-edge).next_down(),
    ] {
        assert_eq!(Real::point(x).truncated(), None);
    }
    for x in [
        0.,
        -0.,
        0.1,
        -1.001,
        1e-120,
        edge.next_down(),
        -edge,
        (-edge).next_up(),
    ] {
        assert_eq!(Real::point(x).truncated(), Some(Interval::point(x as i64)));
    }
    assert_eq!(Real::from_int(Interval::point(i64::MAX)).truncated(), None);
    assert_eq!(
        Real::UNIT
            .binary(Binary::Mul, Real::from_int(Interval::WORD))
            .truncated(),
        Some(Interval::new(i64::MIN + 1024, i64::MAX - 1023))
    );
    assert_eq!(
        Real::point(f64::MAX)
            .binary(Binary::Mul, Real::point(2.))
            .binary(Binary::TrueDiv, Real::point(2.))
            .truncated(),
        None
    );
}

#[test]
fn every_predicted_integer_encloses_each_floating_corner_and_interior_pair() {
    use Binary::*;
    let values = [
        -1e250,
        -1e19,
        -1e10,
        -15.1,
        -0.5,
        -1e-305,
        0.,
        f64::from_bits(1),
        0.1,
        0.8,
        1.0,
        123.25,
        1e18,
        1e20,
        1e290,
    ];
    let mut proved = 0;
    let mut rejected = 0;
    for a in values.windows(3) {
        for b in values.windows(3) {
            let domain = |s: &[f64]| Real::point(s[0]).union(Real::point(s[2]));
            for op in [Add, Sub, Mul, TrueDiv] {
                let Some(interval) = domain(a).binary(op, domain(b)).truncated() else {
                    rejected += 1;
                    continue;
                };
                for &x in a {
                    for &y in b {
                        let result = match op {
                            Add => x + y,
                            Sub => x - y,
                            Mul => x * y,
                            TrueDiv => x / y,
                            _ => unreachable!(),
                        };
                        assert!(result >= i64::MIN as f64 && result < -(i64::MIN as f64));
                        assert!(!interval.excludes(result as i64));
                        proved += 1;
                    }
                }
            }
        }
    }
    assert!(proved > 1000 && rejected > 100);
}

#[test]
fn alternatives_are_canonical_and_unchanged_on_subset_replay() {
    let mut a = Choices::Empty;
    for i in (0..16).rev() {
        assert!(a.join(&Choices::One(i)));
    }
    let mut b = Choices::Empty;
    for i in (0..16).step_by(2) {
        b.join(&Choices::One(i));
    }
    let ptr = a.as_slice().unwrap().as_ptr();
    assert!(!a.join(&b));
    assert_eq!(ptr, a.as_slice().unwrap().as_ptr());
    assert_eq!(a.filtered(|i| i % 2 == 0), b);
    assert!(b.join(&a));
    assert_eq!(a, b);
    assert!(b.join(&Choices::One(16)));
    assert_eq!(b, Choices::Unknown);
}

#[test]
#[cfg(target_pointer_width = "64")]
fn single_site_and_kind_fit_in_two_words_each() {
    assert!(size_of::<Choices<Site>>() <= 16);
    assert!(size_of::<Choices<Kind>>() <= 16);
    assert!(size_of::<Fact>() <= 88);
}

#[test]
fn literal_choices_are_idempotent_bounded_and_pool_safe() {
    let mut p = Program::default();
    let a = Fact::string(p.names.intern("a"));
    let b = Fact::string(p.names.intern("b"));
    let c = Fact::string(p.names.intern("c"));
    let bytes = Fact::bytes(p.bytes.intern(b"a"));
    let mut left = a.clone();
    assert!(left.join(&b, false, false));
    let mut right = b.clone();
    assert!(right.join(&a, true, true));
    assert_eq!(left, right);
    assert!(!left.join(&a, true, true));
    assert!(!left.join(&right, false, false));
    assert!(left.literal.is_some());
    assert_eq!(left.text(), None);
    assert_eq!(left.contents(&p), None);
    assert!(left.join(&c, false, false));
    assert_eq!(left.literal, None);
    assert!(!left.join(&a, false, false));

    // Both pools start at ID zero. Even equal contents do not permit
    // cross-pool projection after a tag test.
    let mut mixed = a.clone();
    assert!(mixed.join(&bytes, false, false));
    assert_eq!(mixed.without(Kind::Str).contents(&p), None);
    assert_eq!(mixed.without(Kind::Bytes).text(), None);
    let mut optional = a.clone();
    assert!(optional.join(&Fact::of(Kind::None), false, false));
    assert_eq!(optional.without(Kind::None).text(), a.text());
    assert_eq!(Fact::string(Symbol::new(u32::MAX)).literal, None);
}
