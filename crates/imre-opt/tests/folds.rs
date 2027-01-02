use imre_frontend::Session;
use imre_ir::{Policy, Source, VerifiedProgram};

fn run(src: &str) -> imre_opt::Statistics {
    let p = Session::new()
        .unwrap()
        .compile(Source {
            name: "read.py".into(),
            text: src.into(),
        })
        .unwrap();
    let mut p = VerifiedProgram::new(p).unwrap();
    let (a, stats) = imre_opt::optimize(&mut p, Policy::default()).unwrap();
    imre_ir::verify(&p).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    stats
}

#[test]
fn expand_only_bound_consumers_with_supported_arguments() {
    for (expr, n) in [
        ("sum([1,2],start=1)", 1),
        ("sum((1,2)) + sum([sum(range(2))])", 3),
        ("sum(range(9),k=4)", 0),
        ("sum(range(9),start=2,other=0)", 0),
        ("sum(iterable=[1,2])", 0),
        ("any([True]) or all([])", 2),
        ("all([True],1)", 0),
    ] {
        assert_eq!(run(&format!("print({expr})")).expanded_folds, n, "{expr}")
    }
}

#[test]
fn preserve_calls_to_rebindings_and_order_of_uses() {
    let s = run("f=sum\ndef sum(xs):return 77\nprint(sum([1]),f(range(7)),all([any([1])]))");
    assert_eq!(s.expanded_folds, 3)
}
