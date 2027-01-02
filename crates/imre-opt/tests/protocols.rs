use imre_analysis::{Analysis, Kind, Observation, Place};
use imre_frontend::Session;
use imre_ir::{Func, Op, Policy, Protocol, Source, VerifiedProgram};

fn run(text: &str) -> (VerifiedProgram, Analysis, imre_opt::Statistics) {
    let original = Session::new()
        .unwrap()
        .compile(Source {
            name: "hooks.py".into(),
            text: text.into(),
        })
        .unwrap();
    let mut program = VerifiedProgram::new(original).unwrap();
    let (a, stats) = imre_opt::optimize(&mut program, Policy::default()).unwrap();
    imre_ir::verify(&program).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    (program, a, stats)
}

#[test]
fn hook_writes_are_visible_to_the_caller_and_effect_analysis() {
    let (p, a, s) = run(
        "class C:\n def __bool__(self):\n  self.x=4\n  return False\nc=C()\nif c: print(9)\nprint(c.x)",
    );
    assert_eq!(s.expanded_protocols, 1);
    let field = Place::Field(imre_ir::Class::at(0), p.names.find("x").unwrap());
    let root = a.frame(Func::at(0));
    assert!(root.effects.contains(&Observation::Write(field)));
    assert_eq!(a.slot(field).exact_int(), Some(4));
    assert!(
        root.calls
            .values()
            .flatten()
            .any(|call| matches!(call.target, Kind::Method(..)))
    );
}

#[test]
fn consumer_results_reach_another_protocol_until_stable() {
    let (p, a, s) = run(
        "class X:\n def __bool__(self): return bool(Y())\nclass Y:\n def __len__(self): return 0\nprint(any([X()]))",
    );
    assert_eq!(s.expanded_folds, 1);
    assert_eq!(s.expanded_protocols, 2);
    let mut hooks = vec![];
    for (i, f) in p.functions.iter().enumerate() {
        let frame = a.frame(Func::at(i));
        for b in f.body.blocks().filter(|&b| frame.live(b)) {
            for &v in f.body.ops(b) {
                if let Op::Special(h) = f.body.op(v) {
                    assert!(matches!(
                        frame.fact(f.body.args(v)[0]).kind(),
                        Some(Kind::Record(_))
                    ));
                    hooks.push(h);
                }
            }
        }
    }
    assert_eq!(hooks, [Protocol::Bool, Protocol::TruthLength]);
}

#[test]
fn absent_hooks_introduce_no_dispatch_blocks() {
    let (p, _, s) = run("class X: pass\nx=X()\nprint(bool(x),not x)");
    assert_eq!(s.expanded_protocols, 0);
    assert_eq!(p.function(Func::at(0)).body.blocks().len(), 1);
}

#[test]
fn implicit_call_in_a_consumer_keeps_both_exception_environments() {
    let (p, a, s) = run(
        "import sys\nclass X:\n def __bool__(self): return sys.exception() is None\nxs=[X()]\ntry: raise Exception\nexcept Exception:\n try: print(any(xs))\n except ValueError: print(42)",
    );
    assert_eq!(s.expanded_protocols, 1);
    assert_eq!(s.expanded_folds, 1);
    let body = &p.function(Func::at(0)).body;
    let frame = a.frame(Func::at(0));
    let mut calls = 0;
    for (&v, targets) in &frame.calls {
        if targets.iter().any(|c| matches!(c.target, Kind::Method(..))) {
            assert!(body.context(v).is_some());
            assert!(matches!(body.inst(v).unwind, imre_ir::Unwind::Handler(_)));
            calls += 1;
        }
    }
    assert_eq!(calls, 1);
}
