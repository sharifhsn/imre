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
