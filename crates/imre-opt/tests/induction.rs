use imre_analysis::{Analysis, Interval, Kind, Place, analyze_verified};
use imre_frontend::Session;
use imre_ir::{Binary, Func, Op, Policy, Program, Source, VerifiedProgram};

fn analyze(text: &str) -> (VerifiedProgram, Analysis) {
    let p = Session::new()
        .unwrap()
        .compile(Source {
            name: "counter.py".into(),
            text: text.into(),
        })
        .unwrap();
    let p = VerifiedProgram::new(p).unwrap();
    let a = analyze_verified(&p, Policy::default()).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    (p, a)
}
fn result(source: &str) -> Interval {
    let (_, a) = analyze(source);
    let value = &a.frame(Func::new(1)).result;
    assert_eq!(value.kind(), Some(Kind::Int));
    value.interval
}

#[test]
fn conditional_feedback_updates_all_dependents() {
    let (p, a) = analyze(
        "def count(items):\n n=0\n for x in items:\n  if x<0: continue\n  if x: n+=1\n return n\ndef copy(y):return y\ndef read():return result\nresult=copy(count([1,0,-1,2]))\nprint(read())",
    );
    assert!(a.stats.bounded_values > 0);
    for f in [1, 2, 3] {
        assert_eq!(a.frame(Func::new(f)).result.interval, Interval::LENGTH);
    }
    let place = Place::Global(
        p.function(Program::ENTRY).file,
        p.names.find("result").unwrap(),
    );
    assert_eq!(a.slot(place).interval, Interval::LENGTH);
}

#[test]
fn differences_of_unit_counts_fit_signed_words() {
    let i = result(
        "def vote(items):\n yes=no=0\n for x in items:\n  if x:yes+=1\n  else:no+=1\n return yes-no\nprint(vote([1,0,1]))",
    );
    assert_eq!(i, Interval::new(-i64::MAX, i64::MAX));
}

#[test]
fn descending_ranges_bound_multiple_updates_and_negative_displacements() {
    let i = result(
        "def f():\n x=11\n for i in range(10,-1,-1):\n  if i: x-=3\n  x+=1\n return x\nprint(f())",
    );
    assert_eq!(i, Interval::new(-11, 22));
}

#[test]
fn temporary_overflow_does_not_justify_narrowing_the_intermediate() {
    let (p, a) =
        analyze("def f(xs):\n x=0\n for i in xs:\n  x+=2\n  x-=1\n return x\nprint(f([3,5]))");
    let f = Func::new(1);
    let body = &p.function(f).body;
    let add = body
        .values()
        .find(|&v| body.op(v) == Op::Augment(Binary::Add))
        .unwrap();
    let sub = body
        .values()
        .find(|&v| body.op(v) == Op::Augment(Binary::Sub))
        .unwrap();
    assert!(!a.frame(f).fact(add).interval.word());
    assert!(a.frame(f).fact(sub).interval.word());
    assert!(a.frame(f).result.interval.word());
}

#[test]
fn initial_bias_unbounded_range_and_non_affine_updates_remain_checked() {
    for (initial, items, change) in [
        ("1", "[1,2]", "x+=1"),
        ("0", "[1,2]", "x+=2"),
        ("1", "[1,2]", "x*=2"),
        ("0", "range(-1,9223372036854775807)", "x+=1"),
        ("9223372036854775807", "range(1)", "x+=1"),
        ("0", "[1,2]", "x+=i"),
    ] {
        let src = format!(
            "def f():\n x={initial}\n for i in {items}:\n  {change}\n return x\nprint(f())"
        );
        assert!(!result(&src).word(), "{src}");
    }
}

#[test]
fn element_growth_is_charged_per_writer_and_per_nested_turn() {
    let src = "def f():\n a=[5,6]\n for i in range(7):\n  for j in range(4,-1,-1):\n   if j: a[0]+=3\n   a[1]=a[0]-1\n return a[0]\nprint(f())";
    let (_, a) = analyze(src);
    assert_eq!(a.stats.bounded_elements, 1);
    let i = a.frame(Func::new(1)).result.interval;
    assert_eq!(i, Interval::new(5 - 35, 6 + 35 * 3));
}

#[test]
fn a_permutation_after_a_fresh_return_cannot_expand_the_domain() {
    let (_, a) = analyze(
        "def f():\n a=3*[2]\n for i in range(14): a[i%3]+=1\n return a\na=f()\ni=10\nwhile i:\n a[0],a[2]=a[2],a[0]\n i-=1\nprint(a[2])",
    );
    let result = &a.frame(Func::new(1)).result;
    assert_eq!(a.stats.bounded_elements, 1);
    assert_eq!(a.elements(&result.sites).interval, Interval::new(2, 16));
}

#[test]
fn no_element_proof_across_unbounded_growth_aliases_and_overflow() {
    for code in [
        "i=0\n while i<15:\n  a[0]+=1\n  i+=1",
        "for i in range(7): a[0]*=2",
        "for i in range(7): a[0]+=2000000000000000000",
        "for i in range(7): a[0]-=2000000000000000000",
        "a.append(1)\n for i in range(7): a[0]+=2",
        "for i in range(10000000000):\n  for j in range(10000000000): a[0]+=1",
        "for i in range(6):\n  j=9\n  while j:\n   a[0]-=2\n   j-=1",
        "for i in range(6):\n  if i: b=a\n  else: b=[2]\n  b[0]+=1",
        "for i in range(7):\n  a[0]+=1\n  if i: bump(a)",
    ] {
        let src =
            format!("def f():\n a=[3]\n {code}\n return a[0]\ndef bump(x): x[0]+=1\nprint(f())");
        let (_, a) = analyze(&src);
        assert_eq!(a.stats.bounded_elements, 0, "{src}");
        assert!(!a.frame(Func::new(1)).result.interval.word(), "{src}");
    }
}

#[test]
fn ordered_feedback_survives_widening_in_both_directions() {
    for condition in ["i<j", "j>i", "not i>=j", "not j<=i"] {
        let code = format!(
            "def f():\n i=0\n j=77\n while {condition}:\n  i+=1\n  j-=1\n return i-j\nprint(f())"
        );
        let i = result(&code);
        assert!(i.word() && !i.excludes(1), "{code} {i:?}");
    }
}

#[test]
fn ordered_exit_is_not_a_bound_on_unrelated_edges_or_overshoot() {
    for code in [
        "def f():\n i=0\n while i<9223372036854775807: i+=2\n return i\nprint(f())",
        "def f():\n i=0\n while i<=9223372036854775807: i+=1\n return i\nprint(f())",
        "def f():\n i=0\n while i<77:\n  if i==12:\n   i=2**76\n   break\n  i+=1\n return i\nprint(f())",
        "def f():\n i=0\n j=0\n while i<99:\n  i+=1\n  j+=2**61\n return j\nprint(f())",
    ] {
        assert!(!result(code).word(), "{code}");
    }
}

#[test]
fn length_flows_through_repetition_copies_filters_and_enumeration() {
    let (_, a) = analyze(
        "def project(xs):\n return [i for i in range(len(list(xs))) if i%2]\ndef read(xs):\n last=0\n for j,v in enumerate(xs,start=3):last=j*(v+1)\n return last\nprint(read(project(20*[1]+[2,3])))",
    );
    assert_eq!(a.stats.bounded_builders, 1);
    let root = a.frame(Func::new(1)).result.sites.only().unwrap();
    assert_eq!(a.slot(Place::Length(root)).interval, Interval::new(0, 22));
    assert_eq!(
        a.frame(Func::new(2)).result.interval,
        Interval::new(0, 24 * 22)
    );
}

#[test]
fn resizing_an_alias_or_a_source_invalidates_bounds() {
    for change in ["a.append(4)", "b=a\n b.extend([4,5])", "a*=3", "grow(a)"] {
        let src = format!(
            "def f():\n a=[v for v in range(3)]\n {change}\n return len(a)\ndef grow(b): b.append(12)\nprint(f())"
        );
        let length = result(&src);
        assert!(
            !length.excludes(9) && !length.excludes(4),
            "{src} {length:?}"
        );
    }
    let n = result(
        "def f():\n a=[5,6]\n b=[grow(a) for i in a if i==5]\n return len(b)\ndef grow(a):\n a.append(7)\n return 1\nprint(f())",
    );
    assert!(!n.excludes(3), "{n:?}");
}

#[test]
fn post_construction_copy_cannot_alias_a_resize() {
    let n = result("def f():\n a=[1,2,3]\n b=list(a)\n b.append(4)\n return len(a)\nprint(f())");
    assert_eq!(n, Interval::point(3));
}

#[test]
fn zero_tests_close_both_directions_of_a_countdown() {
    for (initial, test, step) in [
        ("len(a)", "n", "-=1"),
        ("len(a)", "n!=0", "-=1"),
        ("len(a)", "not n==0", "-=1"),
        ("-len(a)", "0!=n", "+=1"),
        ("-len(a)", "not not n", "+=1"),
    ] {
        let src = format!(
            "def countdown(a):\n n={initial}\n while {test}:\n  n{step}\n return n\nimport sys\nprint(countdown(sys.argv))"
        );
        let (p, a) = analyze(&src);
        let fun = Func::new(1);
        assert_eq!(a.frame(fun).result.exact_int(), Some(0), "{test}");
        let body = &p.function(fun).body;
        for i in body.values() {
            let fact = a.frame(fun).fact(i);
            if fact.kind() == Some(Kind::Int) {
                assert!(
                    fact.interval.word(),
                    "{} {:?} {:?}",
                    test,
                    body.op(i),
                    fact.interval
                );
            }
        }
    }
}

#[test]
fn a_nonzero_guard_does_not_prove_the_sign() {
    let interval =
        result("def f(x):\n if x: return x-1\n return 0\nprint(f(-9223372036854775808),f(1))");
    assert!(!interval.word());
    assert_eq!(
        Interval::WORD.constrained(imre_ir::Compare::Ne, true, Interval::point(0)),
        Some(Interval::WORD)
    );
    assert_eq!(
        Interval::point(i64::MAX).constrained(
            imre_ir::Compare::Ne,
            true,
            Interval::point(i64::MAX)
        ),
        None
    );
}

#[test]
fn thresholds_do_not_depend_on_the_distance_to_zero() {
    for step in [1_i64, -1] {
        let initial = -step * i64::MAX;
        let text = format!(
            "def f():\n n={initial}\n while n:\n  y=n\n  if y==13: y+=2\n  n+={step}\n return n\nprint(f())"
        );
        let (p, a) = analyze(&text);
        let f = Func::new(1);
        assert_eq!(a.frame(f).result.exact_int(), Some(0));
        assert!(a.stats.transfers < 500);
        let body = &p.function(f).body;
        let v = body
            .values()
            .find(|&v| {
                body.op(v) == Op::Augment(Binary::Add)
                    && a.frame(f).fact(body.args(v)[1]).exact_int() == Some(step)
            })
            .unwrap();
        let i = a.frame(f).fact(v).interval;
        assert!(
            i.word() && !i.excludes(0) && !i.excludes(initial + step),
            "{i:?}"
        );
    }
}

#[test]
fn stepping_past_zero_reopens_the_end() {
    for (initial, step) in [(77, -2), (-77, 2)] {
        let text = format!(
            "import sys\ndef f(stop):\n n={initial}\n while n:\n  n+={step}\n  if n==stop: break\n return n\nprint(f(int(sys.argv[1])))"
        );
        let (p, a) = analyze(&text);
        assert!(a.stats.transfers < 500);
        let f = Func::new(1);
        let body = &p.function(f).body;
        let update = body
            .values()
            .find(|&v| matches!(body.op(v), Op::Augment(Binary::Add)))
            .unwrap();
        assert!(!a.frame(f).fact(update).interval.word());
    }
}

#[test]
fn a_machine_word_can_still_need_narrowing() {
    let interval = result(
        "def f(done):\n i=0\n while not done and i<1000:\n  i+=1\n return int(255*i/1000)\nfor done in [True,False]: print(f(done))",
    );
    assert_eq!(interval, Interval::new(0, 255));
    // Converting both operands to double first can change this quotient.
    let (_, a) = analyze("def f():return 9007199254740993/3\nprint(f())");
    assert_eq!(a.frame(Func::new(1)).result.reals.truncated(), None);
}
