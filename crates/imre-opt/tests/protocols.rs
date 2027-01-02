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

#[test]
fn property_rewrites_publish_ordinary_call_effects() {
    let (p, a, s) = run(
        "class Item:\n @property\n def x(self): return self.n\n @x.setter\n def x(self,value): self.n=value\n @x.deleter\n def x(self): self.n=-1\na=Item()\na.x=9\nprint(a.x)\ndel a.x",
    );
    assert_eq!(s.expanded_protocols, 3);
    let frame = a.frame(imre_ir::Program::ENTRY);
    let code = &p.function(imre_ir::Program::ENTRY).body;
    let class = imre_ir::Class::at(0);
    let name = p.names.find("x").unwrap();
    assert!(!a.memory.contains_key(&Place::Field(class, name)));
    assert!(frame.may_write(Place::Field(class, p.names.find("n").unwrap())));
    let mut parts = vec![];
    for b in code.blocks().filter(|&b| frame.live(b)) {
        for &v in code.ops(b) {
            if let Some((n, part)) = imre_ir::Accessor::selected(code.op(v)) {
                assert_eq!(name, n);
                assert!(matches!(frame.fact(v).kind(), Some(Kind::Function(_))));
                parts.push(part);
            }
        }
    }
    parts.sort();
    assert_eq!(parts, imre_ir::Accessor::ALL);
}

#[test]
fn property_class_access_does_not_call_the_getter() {
    let (_, a, s) = run("class A:\n @property\n def x(self): print(5)\nprint(type(A.x).__name__)");
    assert_eq!(s.expanded_protocols, 0);
    assert!(!a.frame(Func::new(1)).reachable());
}

#[test]
fn successful_global_store_excludes_only_the_outer_alternative() {
    for (text, expected) in [
        ("def len(x): return 5\nprint(len('x'))", vec![false]),
        (
            "print(len('x'))\ndef len(x): return 5\nprint(len('x'))",
            vec![true, false],
        ),
        (
            "def len(x): return 5\ndef clear():\n global len\n del len\nclear()\nprint(len('x'))",
            vec![true],
        ),
    ] {
        // A reader in another scope keeps the name shared with the module.
        let (p, _, _) = run(&format!("def other():return len\n{text}"));
        let code = &p.function(imre_ir::Program::ENTRY).body;
        let actual = code
            .values()
            .filter_map(|v| match code.op(v) {
                Op::LoadGlobal(n) if p.name(n) == "len" => Some(!code.args(v).is_empty()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{text}");
    }
}

#[test]
fn reflection_selects_the_same_fields_and_reports_the_same_effects() {
    let (p, a, s) = run(
        "class C: pass\ndef update(c, flag):\n n='x' if flag else 'y'\n setattr(c,n,7)\n print(hasattr(c,n),getattr(c,n,5))\n delattr(c,n)\nupdate(C(),True)\nupdate(C(),False)",
    );
    assert_eq!(s.expanded_attributes, 4);
    let frame = a.frame(Func::new(0));
    for key in ["x", "y"] {
        let slot = Place::Field(imre_ir::Class::at(0), p.names.find(key).unwrap());
        assert_eq!(a.slot(slot).kind(), Some(Kind::Int));
        for effect in [
            Observation::Read(slot),
            Observation::Write(slot),
            Observation::Delete(slot),
        ] {
            assert!(frame.effects.contains(&effect), "{effect:?}");
        }
    }
}

#[test]
fn an_unproved_or_oversized_name_set_cannot_exclude_other_bindings() {
    // A singleton in the first solve does not suffice when a call may
    // later acquire another target. A parameter is an open SSA boundary.
    for expr in [
        "other",
        "'x' if choose else other",
        "'a' if choose else 'b' if choose else 'c' if choose else 'd' if choose else 'e' if choose else 'f' if choose else 'g' if choose else 'h' if choose else 'i'",
    ] {
        let source = format!(
            "class C: pass\ndef probe(other,choose):\n name={expr}\n return hasattr(C(),name)\nprint(probe('z',True),probe('z',False))"
        );
        let (_, _, stats) = run(&source);
        assert_eq!(stats.expanded_attributes, 0, "{expr}");
    }
}

#[test]
fn subclass_operator_precedence_is_rechecked_after_hook_effects() {
    use imre_ir::{Class, OperatorArm, Program};
    let (p, mut a, _) = run(
        "class A:\n def __add__(self,y): return 1\nclass B(A):\n def __radd__(self,x): return NotImplemented\nprint(A()+B())",
    );
    let body = &p.function(Program::ENTRY).body;
    let frame = a.frame(Program::ENTRY);
    let (order, x, y) = body
        .blocks()
        .filter(|&b| frame.live(b))
        .flat_map(|b| body.ops(b))
        .find_map(|&v| {
            let Op::CheckDispatch(plan) = body.op(v) else {
                return None;
            };
            let args = body.args(v);
            Some((
                plan,
                frame.fact(args[0]).clone(),
                frame.fact(args[1]).clone(),
            ))
        })
        .unwrap();
    assert_eq!(order.first, Some(OperatorArm::Right));
    assert_eq!(order.second, Some(OperatorArm::Left));
    assert!(a.valid_operator_order(&p, order, &x, &y));
    a.deleted.insert(Place::ClassMember(
        Class::at(1),
        p.names.find("__radd__").unwrap(),
    ));
    assert!(!a.valid_operator_order(&p, order, &x, &y));
}

#[test]
fn native_operators_keep_their_original_blocks() {
    let (p, _, stats) = run("x=5\ny=2\nprint(-x,x+y,x<y)");
    assert_eq!(stats.expanded_protocols, 0);
    assert_eq!(p.function(Func::at(0)).body.blocks().len(), 1);
}
