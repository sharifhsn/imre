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

#[test]
fn order_keys_are_consumers_and_invalid_bindings_are_not() {
    for (expr, n) in [
        ("min([4,5],key=abs)", 1),
        ("max(3,4,key=None)", 1),
        ("max(set(),default=None)", 1),
        ("min([],other=2)", 0),
        ("min(1,2,default=None)", 0),
        ("max(key=str)", 0),
    ] {
        assert_eq!(run(&format!("print({expr})")).expanded_folds, n, "{expr}");
    }
}

#[test]
fn alternatives_use_a_guarded_residual_call() {
    let stats = run("import sys\nf=min if len(sys.argv)>1 else max\nprint(f([1,3,2]))");
    assert_eq!(stats.expanded_folds, 2);
}
