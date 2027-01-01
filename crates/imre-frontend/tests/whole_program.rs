use imre_analysis::*;
use imre_frontend::Session;
use imre_ir::*;

fn program(text: &str) -> Program {
    Session::new()
        .unwrap()
        .compile(Source {
            name: "test.py".into(),
            text: text.into(),
        })
        .unwrap()
}
fn solve(p: &Program, mode: Integers) -> Analysis {
    let a = analyze(p, Policy { integers: mode }).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    a
}

#[test]
fn recursion_and_actual_arguments_determine_types_without_annotations() {
    let p = program(
        "def odd(n):\n if n==0: return False\n return even(n-1)\ndef even(n):\n if n==0: return True\n return odd(n-1)\nprint(odd(19))\n",
    );
    let a = solve(&p, Integers::Python);
    for frame in &a.frames[1..] {
        assert_eq!(frame.result.kind(), Some(Kind::Bool));
    }
    assert!(a.stats.widenings > 0);
    assert!(a.stats.transfers < 256);
}

#[test]
fn unreachable_writers_do_not_pollute_the_program() {
    let p = program(
        "def f(x):\n if x: return 3\n else: return 1.25\ndef dead(): return unknown()\nprint(f(True))",
    );
    let a = solve(&p, Integers::Python);
    assert!(!a.frames[2].reachable());
    assert_eq!(a.frames[1].result.exact_int(), Some(3));
}

#[test]
fn a_late_alternative_reactivates_paths_and_callers() {
    let p = program(
        "def f(x):\n if x: return 3\n else: return 1.25\nfirst=f(True)\nprint(f(False),first)",
    );
    let a = solve(&p, Integers::Python);
    let result = &a.frames[1].result;
    assert!(result.has(Kind::Int) && result.has(Kind::Float));
    for &value in a.frames[0].calls.keys() {
        assert_eq!(a.frames[0].fact(value), result);
    }
}

#[test]
fn defaults_use_definition_time_values_and_keywords_bind_by_name() {
    let p = program("a=17\ndef add(x,y=a): return x+y\na=10\nprint(add(x=3))");
    let a = solve(&p, Integers::Python);
    assert_eq!(a.frames[1].result.exact_int(), Some(20));
    let call = &a.frames[0].calls.values().next().unwrap()[0];
    assert!(matches!(call.inputs[1], Input::Default(_)));
}

#[test]
fn policy_affects_ranges_without_changing_recursive_effects() {
    let p = program(
        "class Node:\n def __init__(self):\n  self.children=[]\n  self.n=9223372036854775807\n def visit(self,depth):\n  self.n+=1\n  if depth:\n   for child in self.children: child.visit(depth-1)\na=Node()\na.children.append(a)\na.visit(1)",
    );
    let python = solve(&p, Integers::Python);
    let wrap = solve(&p, Integers::Wrap64);
    let visit = Func::new(2);
    assert_eq!(python.frame(visit).effects, wrap.frame(visit).effects);
    let slot = |key: &str| Place::Field(Class::new(0), p.names.find(key).unwrap());
    assert!(!python.slot(slot("n")).interval.word());
    assert!(wrap.slot(slot("n")).interval.word());
    assert!(wrap.frame(visit).may_write(slot("n")));
    assert!(!wrap.frame(visit).may_write(slot("children")));
    let list = wrap.slot(slot("children"));
    let children = wrap.elements(&list.sites);
    assert_eq!(children.kind(), Some(Kind::Record(Class::new(0))));
}

#[test]
fn invalid_call_does_not_masquerade_as_bottom() {
    let p = program("def f(x, /):return x\nprint(f(x=42))");
    let a = analyze(&p, Policy::default()).unwrap();
    assert!(
        a.issues
            .iter()
            .any(|e| e.message.contains("unexpected keyword"))
    );
}

#[test]
fn a_single_integer_policy_connects_calls_fields_and_indexed_values() {
    use imre_layout::{Action, Layout, NumberPath, Ty};
    let p = program(
        "class C:\n def __init__(self,n): self.data=[n]\n def get(self): return self.data[0]+1\ndef f(n): return C(n).get()\nprint(f(9223372036854775808))",
    );
    for (mode, ty, path) in [
        (Integers::Python, Ty::INTEGER, NumberPath::Checked),
        (Integers::Wrap64, Ty::WORD, NumberPath::Word),
    ] {
        let a = solve(&p, mode);
        let plan = imre_layout::lower(&p, &a).unwrap();
        let field = plan.slot(Place::Field(Class::new(0), p.names.find("data").unwrap()));
        assert_eq!(plan.types.get(field), &Layout::List(ty));
        let f = Func::new(3);
        let param = p.function(f).body.params(Body::ENTRY)[0];
        assert_eq!(plan.body(f).ty(param), ty);
        assert_eq!(plan.body(f).result, ty);
        assert!(
            plan.body(Func::new(2))
                .values
                .iter()
                .flatten()
                .any(|i| matches!(i.action,Action::Binary(Binary::Add,k) if k==path))
        );
    }
}

#[test]
fn aliases_choose_one_element_abi_even_with_different_ranges() {
    let p = program(
        "def read(a): return a[0]\nx=[1]\ny=[9223372036854775808]\nprint(read(x), read(y))",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let arrays: Vec<_> = plan
        .body(Program::ENTRY)
        .values
        .iter()
        .flatten()
        .filter(|v| matches!(v.action, imre_layout::Action::List))
        .map(|v| v.ty)
        .collect();
    assert_eq!(arrays.len(), 2);
    assert_eq!(arrays[0], arrays[1]);
    assert_eq!(
        *plan.types.get(arrays[0]),
        imre_layout::Layout::List(imre_layout::Ty::INTEGER)
    );
}

#[test]
fn only_borrowed_receivers_reuse_a_frame_slot() {
    use imre_layout::{Action, Allocation};
    let p = program(
        "class Point:\n def __init__(self, x): self.x=x\n def increment(self): self.x+=1\ndef consume(x):\n p=Point(x)\n p.increment()\n return p.x\ndef escape(x): return Point(x)\ndef publish(x):\n p=Point(x)\n return [p]\nprint(consume(1),escape(1).x,publish(1)[0].x)\n",
    );
    for mode in [Integers::Python, Integers::Wrap64] {
        let a = solve(&p, mode);
        let plan = imre_layout::lower(&p, &a).unwrap();
        let mut decisions = vec![];
        for (i, body) in plan.bodies.iter().enumerate() {
            for inst in body.iter().flat_map(|b| b.values.iter().flatten()) {
                if matches!(inst.action, Action::New(..)) {
                    decisions.push((p.name(p.functions[i].name), inst.allocation));
                }
            }
        }
        assert_eq!(
            decisions,
            [
                ("consume", Allocation::Frame),
                ("escape", Allocation::Managed),
                ("publish", Allocation::Managed)
            ]
        );
    }
}

#[test]
fn cursor_source_retention_is_independent_of_the_item() {
    use imre_layout::{Action, Allocation};
    let p = program(
        "def make():\n x=[2,3]\n return iter(x)\ndef add():\n total=0\n for i in range(10): total+=i\n return total\nmake()\nprint(add())",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    for (i, allocation) in [(1, Allocation::Managed), (2, Allocation::Frame)] {
        let f = Func::at(i);
        let (index, inst) = plan
            .body(f)
            .values
            .iter()
            .enumerate()
            .find_map(|(i, v)| {
                v.as_ref()
                    .filter(|v| matches!(v.action, Action::Iterator))
                    .map(|v| (i, v))
            })
            .unwrap();
        assert_eq!(inst.allocation, allocation);
        let origin = a.slot(Place::IteratorSource(Site {
            function: f,
            value: Value::at(index),
        }));
        assert!(matches!(origin.kind(), Some(Kind::List | Kind::Range)));
        assert!(a.exposure[&origin.sites.only().unwrap()].stored);
    }
}

#[test]
fn values_carried_between_visits_cannot_share_a_frame_address() {
    use imre_layout::{Action, Allocation};
    let p = program(
        "class C: pass\ndef f(n):\n prev=None\n for i in range(n):\n  curr=C()\n  if prev: print(1)\n  prev=curr\nf(5)",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    assert!(
        plan.body(Func::new(1))
            .values
            .iter()
            .flatten()
            .any(|i| matches!(i.action, Action::New(..)) && i.allocation == Allocation::Managed)
    );
}
