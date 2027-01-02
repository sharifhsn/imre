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
fn forward_shallow_observations_and_preserve_snapshots() {
    for read in [
        "len(list(x))",
        "x.copy()[0]",
        "bool(list(x))",
        "list(x)[-1]",
    ] {
        let s = format!("x=[7,8]\nprint({read})");
        assert_eq!(run(&s).forwarded_copies, 1, "{s}")
    }
    for read in [
        "print(x.copy()[bump(x)])",
        "a=list(x)\na.append(5)\nprint(len(a),len(x))",
        "print(x.copy() is x)",
        "print(len(list(iter(x))))",
        "a=x.copy()\nprint(a[0],a[0])",
        "a=list(x)\nif bump(x): a=x\nprint(a[0])",
    ] {
        let s = format!("def bump(x):\n x[0]=44\n return 0\nx=[7,8]\n{read}");
        assert_eq!(run(&s).forwarded_copies, 0, "{s}");
    }
}

#[test]
fn loop_and_copy_edits_share_the_original_graph() {
    let s = run(
        "def f(x):\n n=len(list(x))\n total=0\n for i in range(1,n):\n  if n%i==0:total+=1\n return total==0\nprint(f([1,2,3,4]))",
    );
    assert_eq!(s.shortened_reductions, 1);
    assert_eq!(s.forwarded_copies, 1);
    assert_eq!(s.revised_bodies, 1);
}
