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
        assert_eq!(
            plan.types.get(field),
            &Layout::List(ty, imre_layout::Extent::Inline(1))
        );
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
        imre_layout::Layout::List(imre_layout::Ty::INTEGER, imre_layout::Extent::Inline(1))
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
        let origin = a.slot(Place::IteratorSource(Site::new(f, Value::at(index))));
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

const CHAIN: &str = "\
class Link:
 def __init__(self, tail):
  self.tail = tail
def build(n):
 if n == 0: return Link(None)
 return Link(build(n - 1))
";

#[test]
fn recursive_family_shares_its_abi_proof_across_all_boundaries() {
    use imre_layout::Allocation;
    let p = program(&format!(
        "{CHAIN}\
def consume(n):
 a = build(n)
 b = (a, (a.tail,))
 return b[1][0] is None
def second(x):
 return build(x).tail is not None
print(consume(7), second(0))
"
    ));
    for mode in [Integers::Python, Integers::Wrap64] {
        let a = solve(&p, mode);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        assert_eq!(plan.regions.len(), 1);
        let c = Class::new(0);
        let region = &plan.regions[&c];
        let proof = &region.proof;
        assert_eq!(&*proof.owners, &[Func::new(3), Func::new(4)]);
        assert_eq!(&*proof.builders, &[Func::new(2)]);
        assert_eq!(proof.roots.len(), 2);
        assert_eq!(proof.calls.len(), 3);
        let root = proof.roots[0];
        assert_eq!(
            plan.body(root.function).inst(root.value).allocation,
            Allocation::Region
        );
        plan.regions.get_mut(&c).unwrap().inline = usize::MAX;
        assert!(imre_layout::check(&plan).is_err());
        plan.regions.remove(&c);
        assert!(imre_layout::check(&plan).is_err());
    }
}

#[test]
fn retained_graphs_and_ambiguous_owners_cannot_use_a_region() {
    for tail in [
        "a=build(1)\ndef read():return a.tail\nprint(read() is None)\n",
        "def f(n): return build(n)\nprint(f(2).tail is None)\n",
        "def f(n): return ((build(n),),)\nf(2)\n",
        "def f(n): return [build(n)]\nf(2)\n",
        "def f(n):\n a=build(n)\n return lambda: a\nf(2)\n",
        "def f(n):\n a=build(n)\n yield 3\n return a.tail\nnext(f(2))\n",
        "def f(n):\n a=build(n)\n return id(a)\nf(2)\n",
        "def f(n):\n a=build(n)\n return a is a.tail\nf(2)\n",
        "def f(n):\n a=build(n)\n a.tail=a\nf(2)\n",
        "def f(n):\n a=build(n)\n a.__init__(a)\nf(2)\n",
        "def f(n):\n for i in range(n): build(i)\nf(3)\n",
        "def f(n):\n if n: f(n-1)\n return build(n).tail is None\nf(3)\n",
        "def f(n):\n a=build(n)\n def g(x=a): return x.tail\n g()\nf(3)\n",
        "def f(n):\n a=build(n)\n return a.__init__\nf(3)\n",
    ] {
        let p = program(&format!("{CHAIN}{tail}"));
        let a = solve(&p, Integers::Python);
        assert!(a.record_regions(&p).is_empty(), "{tail}");
    }
}

#[test]
fn untraced_regions_cannot_hide_a_heap_reference() {
    for payload in ["'hi'", "[1]", "1 << 128"] {
        let definition = CHAIN.replace(
            "self.tail = tail",
            &format!("self.tail = tail\n  self.payload = {payload}"),
        );
        let p = program(&format!("{definition}print(build(3).tail is None)\n"));
        let a = solve(&p, Integers::Python);
        assert_eq!(a.record_regions(&p).len(), 1, "{payload}");
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert!(plan.regions.is_empty(), "{payload}");
    }
}

#[test]
fn a_forged_owner_cannot_extend_a_region_across_an_activation() {
    let p = program(&format!("{CHAIN}print(build(9).tail is None)\n"));
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let region = plan.regions.values_mut().next().unwrap();
    region.proof.owners[0] = Func::new(1);
    assert!(imre_layout::check(&plan).is_err());
}

const FIB: &str = "\
def recurse(n):
 if n <= 1: return n
 return recurse(n - 1) + recurse(n - 2)
";

#[test]
fn replay_keys_follow_tuples_and_calls_to_the_outer_repetition() {
    use imre_layout::ReuseSite;
    let p = program(&format!(
        "{FIB}\
def leaf(pair):
 unused, key = pair
 return recurse(key)
def wrap(row):
 return leaf(row)
def work(items):
 for item in items:
  print(wrap(item))
work([(1, 6), (2, 6), (3, 4)])
"
    ));
    let a = solve(&p, Integers::Python);
    let required = [KeyPart {
        argument: 0,
        component: Some(1),
    }];
    let keys = Replay::keys(&p, &a, &a.record_regions(&p));
    for f in [Func::new(2), Func::new(3)] {
        assert_eq!(&*keys[&f], &required);
    }
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    assert_eq!(plan.reuse.len(), 1);
    let (point, proof) = plan.reuse.iter_mut().next().unwrap();
    assert!(matches!(point, ReuseSite::Call(s) if s.function == Func::new(4)));
    assert_eq!(&*proof.parts, &required);
    proof.parts[0].component = Some(0);
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn every_control_or_failure_input_participates_even_for_unused_results() {
    for body in [
        "x, y = row\n if x: return recurse(y)\n return -recurse(y)",
        "x, y = row\n z = 4 // x\n return recurse(y)",
        "return recurse(row[-1]) + row[0]",
        "x, y = row\n return recurse(y if x else 0)",
    ] {
        let p = program(&format!(
            "{FIB}def f(row):\n {body}\nprint(f((1, 4)), f((0, 3)))\n"
        ));
        let a = solve(&p, Integers::Python);
        let keys = Replay::keys(&p, &a, &a.record_regions(&p));
        let parts = &keys[&Func::new(2)];
        assert_eq!(parts.len(), 2, "{body}");
        assert_eq!(parts[0].component, Some(0));
        assert_eq!(parts[1].component, Some(1));
    }
}

#[test]
fn no_replay_through_external_state_or_fresh_results() {
    for body in [
        "print(n)\n return recurse(n)",
        "return recurse(n) + state[0]",
        "return [recurse(n)]",
        "return (n, recurse(n))",
        "state[0] = n\n return recurse(n)",
        "return recurse(n) + global_number",
        "try: return recurse(n)\n except ValueError: return 0",
    ] {
        let p = program(&format!(
            "{FIB}state=[1]\nglobal_number=3\ndef f(n):\n {body}\nf(4)\n"
        ));
        let a = solve(&p, Integers::Python);
        assert!(
            !Replay::keys(&p, &a, &a.record_regions(&p)).contains_key(&Func::new(2)),
            "{body}"
        );
    }
}

#[test]
fn repeated_calls_use_the_current_activation_only() {
    for context in [
        "def run(): print(recurse(5))\nrun()",
        "def run():\n for n in [1,2,3]: yield recurse(n)\nnext(run())",
    ] {
        let p = program(&format!("{FIB}{context}\n"));
        let a = solve(&p, Integers::Python);
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert!(plan.reuse.is_empty());
    }
}

#[test]
fn local_data_can_be_replayed_but_borrowed_records_need_a_new_key() {
    let p = program(&format!(
        "{CHAIN}\
def visit(node):
 if node.tail is None: return 1
 return visit(node.tail) + 1
def length(n):
 return visit(build(n))
def act():
 for n in [8,8,3]:
  print(length(n))
act()
"
    ));
    let a = solve(&p, Integers::Python);
    let keys = Replay::keys(&p, &a, &a.record_regions(&p));
    assert!(!keys.contains_key(&Func::new(3)));
    assert_eq!(
        keys[&Func::new(4)].as_ref(),
        &[KeyPart {
            argument: 0,
            component: None
        }]
    );
}

fn guaranteed(text: &str) -> Vec<String> {
    let p = program(text);
    let a = solve(&p, Integers::Python);
    a.initialized
        .iter()
        .map(|key| match *key {
            Place::Global(_, n) => format!("global.{}", p.name(n)),
            Place::Default(f, n) => format!("{}.{}", p.name(p.function(f).name), p.name(n)),
            Place::Field(c, n) => format!("{}.{}", p.name(p.class(c).name), p.name(n)),
            _ => panic!("unexpected {key:?}"),
        })
        .collect()
}

#[test]
fn presence_requires_every_constructor_path_including_calls() {
    let slots = guaranteed(
        "
def assign(ref):
 ref.right=23
class Entry:
 def __init__(self, flag):
  alias=self
  if flag:
   alias.left=42
  else:
   self.left=7
   self.optional=3
  assign(self)
  self.setup()
 def setup(self):
  self.ready=True
a=Entry(True)
b=Entry(False)
print(a.left,b.optional,a.right,b.ready)
",
    );
    for n in ["Entry.left", "Entry.right", "Entry.ready"] {
        assert!(slots.contains(&n.to_owned()), "{slots:?}");
    }
    assert!(!slots.contains(&"Entry.optional".to_owned()));
}

#[test]
fn reads_publication_and_deletion_invalidate_only_their_proofs() {
    let slots = guaranteed(
        "
class E:
 def __init__(self):
  self.first=1
  self.inspect()
  self.late=4
  self.deleted=8
  publish(self)
  self.after=9
 def inspect(self):
  print(self.late)
def publish(v):
 global exposed
 exposed=v
a=E()
del a.deleted
",
    );
    assert!(slots.contains(&"E.first".into()), "{slots:?}");
    for n in ["E.late", "E.deleted", "E.after"] {
        assert!(!slots.contains(&n.to_owned()), "{slots:?}");
    }
}

#[test]
fn possibly_aliasing_writes_never_establish_identity() {
    let slots = guaranteed(
        "
class Node:
 def __init__(self,other,flag):
  if flag:
   alias=self
  else:
   alias=other
  alias.value=1
a=Node(None,True)
b=Node(a,False)
print(b.value)
",
    );
    assert!(!slots.contains(&"Node.value".into()), "{slots:?}");
}

#[test]
fn early_reads_are_transitive_through_calls_and_default_binding() {
    let slots = guaranteed(
        "
def read(x=3):
 print(x,late,early)
def nested():
 read()
early=8
nested()
late=9
",
    );
    assert!(slots.contains(&"global.early".into()), "{slots:?}");
    assert!(slots.contains(&"read.x".into()), "{slots:?}");
    assert!(!slots.contains(&"global.late".into()), "{slots:?}");
}

#[test]
fn effects_close_over_recursive_groups_without_crossing_sibling_edges() {
    let p = program(
        "
flag=0
other=0
def left(n):
 global flag
 if n==0:
  flag=5
  return 1
 return right(n-1)
def right(n):
 if n<0: return 0
 return left(n-1)
def sibling():
 global other
 other=3
def dead():
 right(1)
sibling()
print(left(9))
",
    );
    let a = solve(&p, Integers::Python);
    let slot = |n: &str| Place::Global(File::at(0), p.names.find(n).unwrap());
    let f = |n: &str| {
        Func::at(
            p.functions
                .iter()
                .position(|f| p.name(f.name) == n)
                .unwrap(),
        )
    };
    let (left, right, sibling) = (f("left"), f("right"), f("sibling"));
    assert_eq!(a.calls.component(left), a.calls.component(right));
    assert_ne!(a.calls.component(left), a.calls.component(sibling));
    assert_eq!(a.calls.component(f("dead")), None);
    let g = a.calls.component(left).unwrap();
    assert!(a.calls.order[g.index()].recursive);
    assert_eq!(a.frame(left).effects, a.frame(right).effects);
    for (i, component) in a.calls.order.iter().enumerate() {
        assert!(component.callees.iter().all(|g| g.index() < i));
    }
    assert!(a.frame(right).may_write(slot("flag")));
    assert!(!a.frame(right).may_write(slot("other")));
    assert!(a.frame(sibling).may_write(slot("other")));
    assert!(!a.frame(sibling).may_write(slot("flag")));
    assert!(a.frame(Program::ENTRY).may_write(slot("other")));
    assert!(a.frame(Program::ENTRY).may_write(slot("flag")));
}

#[test]
fn inherited_methods_use_the_dynamic_receiver_and_c3_order() {
    let p = program(
        "class O:\n def step(self):return self.x\nclass A(O):pass\nclass B(O):x=6\nclass D(A,B):pass\nprint(D().step())",
    );
    let a = solve(&p, Integers::Python);
    assert_eq!(
        a.hierarchy.order(Class::new(3)),
        [3, 1, 2, 0].map(Class::new)
    );
    let f = Func::new(1);
    let receiver = p.function(f).body.params(Body::ENTRY)[0];
    assert_eq!(
        a.frame(f).fact(receiver).kind(),
        Some(Kind::Record(Class::new(3)))
    );
    assert_eq!(a.frame(f).result.exact_int(), Some(6));
    let plan = imre_layout::lower(&p, &a).unwrap();
    assert_eq!(
        plan.types.get(plan.body(f).ty(receiver)),
        &imre_layout::Layout::Record(Class::new(3))
    );
}

#[test]
fn class_order_uses_actual_bindings_and_rejects_inconsistent_precedence() {
    for tail in [
        "class C(A,A):pass",
        "class C(object,A):pass",
        "class L(A,B):pass\nclass R(B,A):pass\nclass C(L,R):pass",
    ] {
        let p = program(&format!("class A:pass\nclass B:pass\n{tail}"));
        let a = analyze(&p, Policy::default()).unwrap();
        assert!(
            a.issues.iter().any(|i| i.message.contains("inconsistent")),
            "{tail}"
        );
    }
}

#[test]
fn static_namespaces_require_single_execution() {
    for (code, ok) in [
        ("for i in range(3):pass\nclass A: x=2", true),
        ("for i in range(3):\n class A: x=i", false),
        ("def make():\n class A: pass\n return A\na=make()", true),
        (
            "def make():\n class A: pass\n return A\na=make()\nb=make()",
            false,
        ),
    ] {
        let p = program(code);
        let a = solve(&p, Integers::Python);
        assert_eq!(imre_layout::lower(&p, &a).is_ok(), ok, "{code}");
    }
}

#[test]
fn custom_hooks_cannot_disappear_into_builtin_actions() {
    for (code, reason) in [
        (
            "class D:\n def __get__(self,obj,owner):return 12\nclass A:d=D()\nprint(A().d)",
            "descriptor",
        ),
        (
            "class D:\n def __set_name__(self,owner,name):print(name)\nclass A:d=D()",
            "__set_name__",
        ),
        (
            "class A:\n def __getattribute__(self,n):return 5\n x=7\nprint(A().x)",
            "__getattribute__",
        ),
        (
            "class A:\n def __setattr__(self,n,v):print(n)\na=A()\na.x=1",
            "__setattr__",
        ),
        (
            "class A:\n def __init__(self):print(12)\ndel A.__init__\na=A()",
            "initializer",
        ),
        ("class A:\n def __new__(cls): return 4\na=A()", "__new__"),
        (
            "class A:\n def __init_subclass__(cls):print(3)\nclass B(A):pass",
            "__init_subclass__",
        ),
    ] {
        let p = program(code);
        let a = solve(&p, Integers::Python);
        let Err(issue) = imre_layout::lower(&p, &a) else {
            panic!("silently lowered {code}")
        };
        assert!(issue.message.contains(reason), "{issue:?} for {code}");
    }
}

#[test]
fn a_finite_callee_union_requires_each_binding_in_order() {
    use imre_layout::{Action, Layout, Ty};
    let p = program(
        "def f(a,b=2):return a+b\ndef g(b=3,a=7):return a*b\nfor op in [f,g]:print(op(a=1))",
    );
    let a = solve(&p, Integers::Python);
    let main = &p.function(Program::ENTRY).body;
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let site = main
        .values()
        .find(|&v| matches!(main.op(v), Op::CallNamed(_)))
        .unwrap();
    let callee = main.args(site)[0];
    let caller = plan.body(Program::ENTRY);
    let Layout::Variant(tags) = plan.types.get(caller.ty(callee)) else {
        panic!("missing callee union")
    };
    assert_eq!(tags.len(), 2);
    assert_ne!(tags[0].1, tags[1].1);
    for &(k, t) in tags {
        assert_eq!(*plan.types.get(t), Layout::Target(k, Ty::ERASED));
    }
    let mut bindings = vec![];
    for choice in caller.inst(site).leaves() {
        let Action::Direct(call) = &choice.action else {
            panic!("missing target")
        };
        bindings.push(call.inputs.clone());
    }
    assert!(matches!(
        bindings[0][..],
        [Input::Value(_), Input::Default(_)]
    ));
    assert!(matches!(
        bindings[1][..],
        [Input::Default(_), Input::Value(_)]
    ));
    let action = &mut plan.bodies[0].as_mut().unwrap().values[site.index()]
        .as_mut()
        .unwrap()
        .action;
    let Action::Dispatch(arms) = action else {
        panic!("expected dispatch")
    };
    arms.swap(0, 1);
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("alternative")
    );
    let action = &mut plan.bodies[0].as_mut().unwrap().values[site.index()]
        .as_mut()
        .unwrap()
        .action;
    let Action::Dispatch(arms) = action else {
        panic!("expected dispatch")
    };
    *arms = Box::new([arms[0].clone()]);
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("incomplete dispatch")
    );
}

#[test]
fn a_callable_instance_uses_the_class_protocol_even_with_a_shadow() {
    let p = program(
        "class Base:\n def __call__(self,x):return 8\nclass Item(Base):pass\ndef shadow(x):return 9\nobj=Item()\nobj.__call__=shadow\nprint(obj(2),obj.__call__(2))",
    );
    let a = solve(&p, Integers::Python);
    imre_layout::lower(&p, &a).unwrap();
    let calls = &a.frame(Program::ENTRY).calls;
    let record = calls
        .values()
        .flatten()
        .find(|b| matches!(b.target, Kind::Record(_)))
        .unwrap();
    assert_eq!(record.inputs[0], Input::Receiver);
    assert_eq!(a.frame(record.callee).result.exact_int(), Some(8));
    let stored = calls
        .values()
        .flatten()
        .find(|b| matches!(b.target, Kind::Function(_)))
        .unwrap();
    assert_eq!(a.frame(stored.callee).result.exact_int(), Some(9));
}

#[test]
fn repeated_definitions_cannot_alias_a_single_default_cell() {
    let p = program(
        "def factory(n):\n def report(x=n):return x\n return report\none=factory(1)\ntwo=factory(2)\nprint(one(),two())",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let report = Func::new(2);
    assert!(plan.environment(report).is_some());
    assert!(plan.environment(Func::new(1)).is_none());
    assert!(!a.unique_functions.contains(&report));
}

#[test]
fn packed_arguments_share_one_binding_and_preserve_keyword_order() {
    let p = program(
        "def f(x, /, y=4, *args, z, **kw):return args[0]+kw['x']\nf(1,2,3,z=7,b=8,x=9,args=10)",
    );
    let a = solve(&p, Integers::Python);
    let call = &a.frames[0].calls.values().next().unwrap()[0];
    assert!(matches!(
        call.inputs[..],
        [
            Input::Value(_),
            Input::Value(_),
            Input::Varargs,
            Input::Value(_),
            Input::Kwargs
        ]
    ));
    assert_eq!(call.positional().len(), 1);
    assert_eq!(
        call.keywords()
            .iter()
            .map(|&(k, _)| p.name(k))
            .collect::<Vec<_>>(),
        ["b", "x", "args"]
    );
    let plan = imre_layout::lower(&p, &a).unwrap();
    let args = p.function(call.callee).body.params(Body::ENTRY);
    assert!(
        matches!(plan.types.get(plan.body(call.callee).ty(args[2])),imre_layout::Layout::Tuple(parts) if parts.len()==1)
    );
    assert!(matches!(
        plan.types.get(plan.body(call.callee).ty(args[4])),
        imre_layout::Layout::Dict(
            imre_layout::Ty::TEXT,
            imre_layout::Ty::WORD,
            imre_layout::Order::Unobserved
        )
    ));
}

#[test]
fn unused_argument_packs_erase_storage_but_keep_actual_effects() {
    let p = program("def f(*args,**kw):return 7\nf(print(1),k=print(2))\nf()");
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let f = Func::new(1);
    assert!(a.frames[0].effects.contains(&Observation::External));
    for &param in p.function(f).body.params(Body::ENTRY) {
        assert_eq!(plan.body(f).ty(param), imre_layout::Ty::ERASED);
    }
    assert!(!plan.types.rows().any(|(_, layout)| matches!(
        layout,
        imre_layout::Layout::Dict(..) | imre_layout::Layout::Tuple(_)
    )));
}

#[test]
fn packs_do_not_hide_binding_errors() {
    for (source, message) in [
        ("def f(a, /, **kw): pass\nf(a=4)", "missing argument a"),
        (
            "def f(a, *v, **kw): pass\nf(4,a=1)",
            "multiple values for a",
        ),
        ("def f(*v, k): pass\nf(1,2)", "missing argument k"),
    ] {
        let a = analyze(&program(source), Policy::default()).unwrap();
        assert!(
            a.issues.iter().any(|e| e.message.contains(message)),
            "{:?}",
            a.issues
        );
    }
}

#[test]
fn shared_cells_flow_through_intervening_environments() {
    let mut p = program(
        "def make(a,b):\n def middle():\n  def put(x):\n   nonlocal a\n   a=x\n  def read():return a+b\n  return put,read\n return middle\np,r=make(4,5)()\np(9)\nprint(r())",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let make = Func::new(1);
    let middle = Func::new(2);
    let put = Func::new(3);
    let read = Func::new(4);
    let first = p.names.find("a").unwrap();
    assert_eq!(p.function(middle).captures.len(), 2);
    let target = a.slot(Place::Capture(middle, first)).sites.only().unwrap();
    assert_eq!(target.function, make);
    assert_eq!(
        a.slot(Place::Capture(read, first)).sites.only(),
        Some(target)
    );
    assert!(a.frame(put).may_write(Place::Cell(target)));
    assert!(
        a.frame(read)
            .effects
            .contains(&Observation::Read(Place::Cell(target)))
    );
    assert!(!a.frame(read).may_write(Place::Cell(target)));
    assert!(plan.environment(make).is_none());
    assert!(plan.environment(middle).is_some());
    p.functions[middle.index()].captures.reverse();
    assert!(verify(&p).unwrap_err().contains("wrong capture"));
}

#[test]
fn repeated_identity_is_free_without_an_observer() {
    for (result, expected) in [("a()+b()", false), ("a is b", true)] {
        let p = program(&format!(
            "def f():return lambda: 3\na=f()\nb=f()\nprint({result})"
        ));
        let a = solve(&p, Integers::Python);
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert_eq!(plan.environment(Func::new(2)).is_some(), expected);
    }
}

#[test]
fn eager_scopes_only_require_cells_if_a_callable_crosses_the_boundary() {
    let p = program("def f(x):return [x+i for i in range(3)]\nprint(f(4)[1])");
    let body = &p.functions[1].body;
    assert!(body.values().all(|v| body.op(v).cell().is_none()));
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    assert!(!plan.types.rows().any(|(_, ty)| matches!(
        ty,
        imre_layout::Layout::Environment(_) | imre_layout::Layout::Cell(_)
    )));
}

#[test]
fn an_immutable_capture_can_be_the_entire_native_environment() {
    use imre_layout::{Allocation, Layout, Ty};
    let p = program("def add(x):return lambda y:x+y\nf=add(2)\ng=add(3)\nprint(f(4),g(7))");
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let f = Func::new(2);
    assert!(plan.direct_environment(f));
    assert_eq!(
        plan.types.get(plan.environment(f).unwrap()),
        &Layout::Frozen(Ty::WORD)
    );
    assert_eq!(a.immutable_cells.len(), 1);
    for op in plan.body(Func::new(1)).values.iter().flatten() {
        assert_eq!(op.allocation, Allocation::None);
    }
}

#[test]
fn a_late_store_or_a_deletion_disallows_copying_a_capture() {
    for body in [
        " x=5\n f=lambda:x\n x=7\n return f",
        " f=lambda:x\n x=5\n return f",
        " x=5\n f=lambda:x\n del x\n return f",
        " for x in range(5):\n  f=lambda:x\n return f",
        " x=5\n def inc():\n  nonlocal x\n  x+=1\n  return x\n return inc",
    ] {
        let p = program(&format!("def make():\n{body}\nf=make()\nprint(f())"));
        let a = solve(&p, Integers::Python);
        assert!(a.immutable_cells.is_empty(), "{body}");
    }
}

#[test]
fn changing_a_checked_add_to_a_word_is_a_verifier_error() {
    use imre_layout::{Action, NumberPath};
    let p = program("def add(x):return x+1\nprint(add(9223372036854775807))");
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let mut edits = 0;
    for inst in plan
        .bodies
        .iter_mut()
        .flatten()
        .flat_map(|b| b.values.iter_mut().flatten())
    {
        if let Action::Binary(Binary::Add, path) = &mut inst.action {
            assert_eq!(*path, NumberPath::Checked);
            *path = NumberPath::Word;
            edits += 1;
        }
    }
    assert_eq!(edits, 1);
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("arithmetic plan")
    );
}

#[test]
fn quotient_and_bitwise_boolean_have_distinct_lowerings() {
    use imre_layout::{NumberPath as N, Ty as T, Types};
    let types = Types::default();
    assert_eq!(
        types.binary_path(Binary::TrueDiv, T::WORD, T::WORD, T::FLOAT),
        Ok(N::WordRatio)
    );
    assert_eq!(
        types.binary_path(Binary::TrueDiv, T::INTEGER, T::WORD, T::FLOAT),
        Ok(N::WideRatio)
    );
    assert_eq!(
        types.binary_path(Binary::TrueDiv, T::FLOAT, T::WORD, T::FLOAT),
        Ok(N::Float)
    );
    assert_eq!(
        types.binary_path(Binary::Xor, T::BOOL, T::BOOL, T::BOOL),
        Ok(N::Boolean)
    );
    assert_eq!(
        types.binary_path(Binary::And, T::INTEGER, T::WORD, T::WORD),
        Ok(N::Checked)
    );
    assert!(
        types
            .binary_path(Binary::TrueDiv, T::WORD, T::WORD, T::WORD)
            .is_err()
    );
}

#[test]
fn a_fresh_result_can_use_its_unique_callers_frame() {
    let p = program(
        "def make(x):return [x]*4\nfor i in range(100):\n values=make(i)\n while values[0]: values[0]-=1\n print(values[1])",
    );
    for mode in [Integers::Python, Integers::Wrap64] {
        let a = solve(&p, mode);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let maker = Func::new(1);
        let buf = plan.result_buffer(maker).unwrap();
        assert_eq!(buf.owner.function, Program::ENTRY);
        assert!(buf.capacity >= 4);
        let producer = a.frame(maker).result.sites.only().unwrap();
        assert_eq!(a.exposure[&producer].destination, Some(buf.owner));
        plan.buffers.get_mut(&producer).unwrap().capacity = u32::MAX;
        assert!(
            imre_layout::check(&plan)
                .unwrap_err()
                .message
                .contains("buffer")
        );
    }
}

#[test]
fn caller_storage_does_not_survive_resize_escape_or_live_aliases() {
    for rest in [
        "x=make(2)\ny=make(3)\nprint(x[0],y[0])",
        "prev=[10]\nfor i in range(10):\n x=make(i)\n print(prev[0])\n prev=x",
        "x=make(3)\nx.append(6)\nprint(x[1])",
        "x=make(3)\nx+=x\nprint(x[1])",
        "x=make(3)\nprint(x is x)",
        "saved=[]\nfor i in range(3):saved.append(make(i))\nprint(saved[0][0])",
        "def expose(x):return x\nx=make(4)\nprint(expose(x)[0])",
    ] {
        let p = program(&format!("def make(x):return [x]\n{rest}"));
        let a = solve(&p, Integers::Python);
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert!(plan.result_buffer(Func::new(1)).is_none(), "{rest}");
    }
}

#[test]
fn cursor_products_are_independent_of_the_producing_iterator() {
    use imre_layout::{Action, Ty};
    let p = program(
        "def make():\n return enumerate(zip([1,2], 'ab'), -1)\nfor n,(a,b) in make(): print(n,a,b)",
    );
    let a = solve(&p, Integers::Python);
    assert_eq!(a.adapters.len(), 2);
    for &site in a.adapters.keys() {
        let item = a.slot(Place::Element(site));
        let tuple = item.sites.only().unwrap();
        assert_ne!(tuple, site);
        assert_eq!(a.value(site).kind(), Some(Kind::Iterator));
        assert_eq!(a.value(tuple).kind(), Some(Kind::Tuple(2)));
        assert!(!a.slot(Place::Component(tuple, 1)).bottom());
    }
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let mut steps = 0;
    for inst in plan
        .bodies
        .iter_mut()
        .flatten()
        .flat_map(|b| b.values.iter_mut().flatten())
    {
        if matches!(inst.action, Action::Advance) {
            inst.ty = Ty::BOOL;
            steps += 1
        }
    }
    assert_eq!(steps, 1);
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("step payload")
    );
}

#[test]
fn division_uses_semantic_signs_and_rejects_corrupt_proofs() {
    use imre_layout::{Action, NumberPath};
    for mode in [Integers::Python, Integers::Wrap64] {
        let p = program("def f(x):return (x//3,x%2,1.0/(x+1))\nfor i in range(15):print(f(i)[0])");
        let a = solve(&p, mode);
        let plan = imre_layout::lower(&p, &a).unwrap();
        let actions: Vec<_> = plan
            .body(Func::new(1))
            .values
            .iter()
            .flatten()
            .filter_map(|v| {
                if let Action::Binary(op, path) = v.action {
                    Some((op, path))
                } else {
                    None
                }
            })
            .collect();
        assert!(actions.contains(&(Binary::FloorDiv, NumberPath::UnsignedDivision)));
        assert!(actions.contains(&(Binary::Rem, NumberPath::UnsignedDivision)));
        assert!(actions.contains(&(Binary::TrueDiv, NumberPath::NonzeroFloatDivision)));

        let p = program("def f(x):return x//3\nfor i in range(-3,4):print(f(i))");
        let a = solve(&p, mode);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let mut saw_signed = false;
        for inst in plan.bodies[1].as_mut().unwrap().values.iter_mut().flatten() {
            if let Action::Binary(Binary::FloorDiv, path) = &mut inst.action {
                assert_eq!(*path, NumberPath::Word);
                *path = NumberPath::UnsignedDivision;
                saw_signed = true;
            }
        }
        assert!(saw_signed);
        assert!(
            imre_layout::check(&plan)
                .unwrap_err()
                .message
                .contains("arithmetic plan")
        );
    }
}

#[test]
fn system_objects_use_the_target_and_distinct_versions() {
    let p = program(
        "import sys\ndef impl():return sys.implementation.name\ndef lang():return sys.version_info.major\ndef build():return sys.implementation.version[0]\nprint(impl(),lang(),build())",
    );
    let a = solve(&p, Integers::Python);
    assert_eq!(p.name(a.frames[1].result.text().unwrap()), "imre");
    assert_eq!(a.frames[2].result.exact_int(), Some(3));
    assert_eq!(
        a.frames[3].result.exact_int(),
        Some(env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap())
    );
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let site = *a
        .projections
        .iter()
        .find(|(_, entry)| matches!(entry, Projection::Constant(Constant::Text(_))))
        .unwrap()
        .0;
    let b = plan.bodies[site.function.index()].as_mut().unwrap();
    b.values[site.value.index()].as_mut().unwrap().action =
        imre_layout::Action::Constant(Constant::Integer(42));
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn later_tuple_inputs_reopen_the_guard() {
    let p = program(
        "def gate(x):\n if x<(3,15):return 1\n return 'no'\nprint(gate((3,14)),gate((3,15)))",
    );
    let a = solve(&p, Integers::Python);
    assert!(a.frames[1].result.has(Kind::Int));
    assert!(a.frames[1].result.has(Kind::Str));
    let p = program(
        "import sys\nif sys.version_info>=(3,15): failing()\nif sys.version_info<(3,14): failing()\nif sys.platform=='win32': windows()\nprint(8)",
    );
    solve(&p, Integers::Python);
}

#[test]
fn widening_a_stored_text_receiver_reopens_the_call() {
    let p = program(
        "def check(s):\n m=s.endswith\n if m(('a','b')):return 1\n return 'no'\nprint(check('a'),check('c'))",
    );
    let a = solve(&p, Integers::Python);
    assert!(a.frames[1].result.has(Kind::Int));
    assert!(a.frames[1].result.has(Kind::Str));
    let p = program(
        "import sys\nm=sys.platform.startswith\nif m(('win','cygwin')): windows()\nif not m('n',2,3): other()\nprint(8)",
    );
    solve(&p, Integers::Python);
}

#[test]
fn slice_bounds_follow_aliases_and_invalidate_unit_stride() {
    let p =
        program("def cut(k): return 'abcdef'[k]\nprint(cut(slice(3)),cut(slice(None,None,-1)))");
    let a = solve(&p, Integers::Python);
    assert_eq!(a.sections.len(), 1);
    let (&site, section) = a.sections.iter().next().unwrap();
    assert_eq!(section, &Section::Span { contiguous: false });
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let body = plan.bodies[site.function.index()].as_mut().unwrap();
    body.values[site.value.index()].as_mut().unwrap().action =
        imre_layout::Action::Section(Box::new(Section::Span { contiguous: true }));
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn tuple_slice_keeps_selected_fields_and_unbounded_shapes_fail_closed() {
    let p = program("def select(t): return t[::-2]\nx=select(('é',0,3.5,True,5))");
    let a = solve(&p, Integers::Python);
    let root = a.frames[1].result.sites.only().unwrap();
    let kinds = [0, 1, 2].map(|i| a.slot(Place::Component(root, i)).kind().unwrap());
    assert_eq!(kinds, [Kind::Int, Kind::Float, Kind::Str]);
    let p = program("def select(k): return (1,2,3)[:k]\na=select(1)\nb=select(2)");
    let a = analyze(
        &p,
        Policy {
            integers: Integers::Python,
        },
    )
    .unwrap();
    assert!(
        a.issues
            .iter()
            .any(|problem| problem.message.contains("variable-length tuple slice"))
    );
}

#[test]
fn builtin_fallback_keeps_the_logical_target() {
    let p = program("abs: int\ndef apply(x): return abs(x)\nprint(apply(-5))");
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let inst = plan
        .bodies
        .iter_mut()
        .flatten()
        .flat_map(|body| body.values.iter_mut().flatten())
        .find(|v| matches!(v.action, imre_layout::Action::Forward))
        .unwrap();
    assert!(matches!(
        plan.types.get(inst.ty),
        imre_layout::Layout::Target(Kind::Native(Builtin::Abs), _)
    ));
    inst.action = imre_layout::Action::Receiver;
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn ungrounded_reads_name_the_missing_binding() {
    let p = program("def compute():return missing_dependency(3)\nprint(compute())");
    let a = analyze(
        &p,
        Policy {
            integers: Integers::Python,
        },
    )
    .unwrap();
    assert!(
        a.issues.iter().any(|problem| problem
            .message
            .contains("global `missing_dependency` in compute")),
        "{:?}",
        a.issues
    );
}

#[test]
fn binary_literals_follow_bound_methods_and_reject_invalid_pool_ids() {
    let p = program(
        r"
def get():return b'\x00' b'\xff\xc3\xa9'
def ends(x):return x.endswith
if not ends(get())(b'\xc3',1,-1):unreachable_name()
if get().startswith(b'',5):unreachable_name()
if get()[0]>255:unreachable_name()
if b'\xaa'==b'\xbb':unreachable_name()
print(get(),len(get()))
",
    );
    let a = solve(&p, Integers::Python);
    let literal = &a.frames[1].result;
    assert_eq!(literal.kind(), Some(Kind::Bytes));
    assert_eq!(literal.text(), None);
    assert_eq!(literal.contents(&p), Some(&[0, 255, 195, 169][..]));
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let inst = plan.bodies[1]
        .as_mut()
        .unwrap()
        .values
        .iter_mut()
        .flatten()
        .find(|v| matches!(v.action, imre_layout::Action::Bytes(_)))
        .unwrap();
    assert_eq!(inst.ty, imre_layout::Ty::BYTES);
    inst.action = imre_layout::Action::Bytes(Blob::new(u32::MAX));
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn exact_contents_require_an_exact_kind() {
    let p = program(
        r"
def test(x):
    if x=='same':return 0
    return b'different'
print(test('same'),test(1))
",
    );
    let a = solve(&p, Integers::Python);
    assert!(a.frames[1].result.has(Kind::Int));
    assert!(a.frames[1].result.has(Kind::Bytes));
    assert!(a.frames[1].result.contents(&p).is_none());
    assert_eq!(
        a.frames[1].result.without(Kind::Int).contents(&p),
        Some(&b"different"[..])
    );
}

#[test]
fn float_conversion_checks_its_operand_even_when_the_result_wraps() {
    use imre_layout::{Action, Ty};
    for mode in [Integers::Python, Integers::Wrap64] {
        let p = program(
            "import random\ndef index(x):return int(x)\ndef sample(size): return index(random.random()*size)\nprint(sample(9223372036854775807))",
        );
        let a = solve(&p, mode);
        let f = Func::new(1);
        assert_eq!(
            a.frame(f).result.interval,
            Interval::new(0, i64::MAX - 1023)
        );
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert!(
            plan.body(f)
                .values
                .iter()
                .flatten()
                .any(|v| matches!(v.action, Action::Truncate) && v.ty == Ty::WORD)
        );

        for input in [
            "1e999",
            "float(9223372036854775807)",
            "1e300*1e300",
            "-9223372036854777856.0",
            "1e999 - 1e999",
            "3.0**90.0",
        ] {
            let p = program(&format!("def f(x):return int(x)\nprint(f(1.0),f({input}))"));
            let a = solve(&p, mode);
            let mut plan = imre_layout::lower(&p, &a).unwrap();
            let conv = plan.bodies[1]
                .as_mut()
                .unwrap()
                .values
                .iter_mut()
                .flatten()
                .find(|i| matches!(i.action, Action::Native(Builtin::Int)))
                .unwrap();
            assert_eq!(
                conv.ty,
                if mode == Integers::Python {
                    Ty::INTEGER
                } else {
                    Ty::WORD
                }
            );
            conv.action = Action::Truncate;
            assert!(
                imre_layout::check(&plan)
                    .unwrap_err()
                    .message
                    .contains("truncation")
            );
        }
    }
}

#[test]
fn floating_recurrence_widens_before_an_unbounded_truncation() {
    let p = program(
        "import sys\ndef drift(n):\n x=0.125\n while n>0:\n  x*=2.0\n  n-=1\n return int(x)\nprint(drift(int(sys.argv[1])))",
    );
    let a = solve(&p, Integers::Python);
    assert!(!a.frame(Func::new(1)).result.interval.word());
    assert!(a.stats.transfers < 500);
}

#[test]
fn order_and_view_identity_are_independent_storage_observations() {
    use imre_layout::{Action, Allocation, Layout, Order, Ty};
    let p = program(
        "a={1:2}\nb={1:2}\nprint(a[1])\ndef read(d):return list(d.values())[0]\nprint(read(b))\nx=b.keys()\nprint(x is b.keys())",
    );
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    for order in [Order::Insertion, Order::Unobserved] {
        assert!(
            plan.types
                .lookup(&Layout::Dict(Ty::WORD, Ty::WORD, order))
                .is_some()
        );
    }
    let mut seen = Vec::new();
    for frame in plan.bodies.iter().flatten() {
        for instr in frame.values.iter().flatten() {
            if let Action::Member(Member::View(kind)) = instr.action {
                let Layout::DictView { identity, .. } = plan.types.get(instr.ty) else {
                    panic!()
                };
                assert_eq!(*identity, kind == ProjectionKind::Keys);
                assert_eq!(*identity, instr.allocation != Allocation::None);
                seen.push(kind);
            }
        }
    }
    assert_eq!(seen.len(), 3);
    let instr = plan.bodies[1]
        .as_mut()
        .unwrap()
        .values
        .iter_mut()
        .flatten()
        .find(|x| matches!(x.action, Action::Member(Member::View(_))))
        .unwrap();
    instr.action = Action::Member(Member::View(ProjectionKind::Items));
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("ordered mapping")
    );
}

#[test]
fn bounds_use_the_shortest_stable_alias_and_index_sign() {
    use imre_layout::{Action, Bounds};
    for mode in [Integers::Python, Integers::Wrap64] {
        let p = program(
            "def change(a,i):\n a[-1]=a[0]+a[i]\n return a[2]\nprint(change([1,2],-2),change([3,4,5],1))",
        );
        let a = solve(&p, mode);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let body = plan.bodies[1].as_mut().unwrap();
        let mut found = Vec::new();
        for i in body.values.iter().flatten() {
            match i.action {
                Action::Index(bounds) => found.push(bounds),
                Action::SetIndex(bounds) => assert_eq!(bounds, Bounds::FromEnd),
                _ => {}
            }
        }
        assert_eq!(found, [Bounds::Forward, Bounds::Either, Bounds::Checked]);
        let i = body
            .values
            .iter_mut()
            .flatten()
            .find(|i| matches!(i.action, Action::Index(Bounds::Either)))
            .unwrap();
        i.action = Action::Index(Bounds::Forward);
        assert!(
            imre_layout::check(&plan)
                .unwrap_err()
                .message
                .contains("stable bound")
        );
    }
}

#[test]
fn resize_through_an_alias_keeps_subscript_and_unpack_checks() {
    use imre_layout::{Action, Bounds, Evidence};
    for resize in [false, true] {
        let op = if resize { "b.append(7)" } else { "b[1]=7" };
        let p = program(&format!(
            "def change(b):{op}\ndef read(a):\n change(a)\n x,y=a\n return x+y+a[1]\nprint(read([3,4]))"
        ));
        let a = solve(&p, Integers::Python);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let body = plan.bodies[2].as_mut().unwrap();
        let idx = body
            .values
            .iter()
            .flatten()
            .find_map(|i| {
                if let Action::Index(b) = i.action {
                    Some(b)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(
            idx,
            if resize {
                Bounds::Checked
            } else {
                Bounds::Forward
            }
        );
        let inst = body
            .values
            .iter_mut()
            .flatten()
            .find(|i| matches!(i.action, Action::Unpack { .. }))
            .unwrap();
        assert!(matches!(inst.action,Action::Unpack{arity:2,exact} if exact!=resize));
        if resize {
            inst.evidence = Evidence::Proven;
            inst.action = Action::Unpack {
                arity: 2,
                exact: true,
            };
            assert!(
                imre_layout::check(&plan)
                    .unwrap_err()
                    .message
                    .contains("exact size")
            );
        }
    }
}

#[test]
fn inline_payloads_require_one_invariant_extent_for_the_entire_group() {
    use imre_layout::{Action, Extent, Layout, Ty};
    for (src, expected) in [
        (
            "def read(a): return a[1]\nx=[4,5]\ny=[7,8]\nprint(read(x),read(y))",
            Extent::Inline(2),
        ),
        (
            "def read(a): return a[1]\nx=[4,5]\ny=[7,8,9]\nprint(read(x),read(y))",
            Extent::Resizable,
        ),
        (
            "def read(a): return a[1]\nx=[4,5]\ny=[7,8]\nprint(read(x),read(y))\nx.append(6)",
            Extent::Resizable,
        ),
        (
            "def read(a): return a[1]\nx=[4,5]\ny=list(range(2))\nprint(read(x),read(y))",
            Extent::Resizable,
        ),
    ] {
        let p = program(src);
        let a = solve(&p, Integers::Python);
        let plan = imre_layout::lower(&p, &a).unwrap();
        let mut seen = 0;
        for inst in plan
            .body(Program::ENTRY)
            .values
            .iter()
            .flatten()
            .filter(|i| matches!(i.action, Action::List))
        {
            assert_eq!(plan.types.get(inst.ty), &Layout::List(Ty::WORD, expected));
            seen += 1;
        }
        assert_ne!(seen, 0);
    }
    let p = program("a=[4,5]\nb=[4,5,6]");
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let too_small = plan
        .types
        .lookup(&Layout::List(Ty::WORD, Extent::Inline(2)))
        .unwrap();
    let b = plan.bodies[0]
        .as_mut()
        .unwrap()
        .values
        .iter_mut()
        .flatten()
        .filter(|i| matches!(i.action, Action::List))
        .nth(1)
        .unwrap();
    b.ty = too_small;
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("invariant literal shape")
    );
}

#[test]
fn exceptions_capture_the_state_before_each_instruction() {
    let p = program(
        "def run(k):\n x=1\n try:\n  a=12//k\n  x=2\n  b=18//k\n  x=3\n except ArithmeticError:\n  return x\n return a+b\nprint(run(0),run(3))",
    );
    let f = Func::new(1);
    let body = &p.function(f).body;
    let graph = verify_body(body).unwrap();
    let mut assignments = Vec::new();
    for v in body
        .values()
        .filter(|&v| body.op(v) == Op::Binary(Binary::FloorDiv))
    {
        let Unwind::Handler(e) = body.inst(v).unwind else {
            panic!()
        };
        assert!(!graph.available_on(v, e));
        let [x] = body.inputs(e) else {
            panic!("expected exactly one demanded binding")
        };
        assert!(graph.available_on(*x, e));
        let Op::Int(n) = body.op(*x) else { panic!() };
        assignments.push(p.name(n));
    }
    assert_eq!(assignments, ["1", "2"]);
    let a = solve(&p, Integers::Python);
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let filter = plan.bodies[1]
        .as_mut()
        .unwrap()
        .values
        .iter_mut()
        .flatten()
        .find(|i| matches!(i.action, imre_layout::Action::Handles))
        .unwrap();
    filter.ty = imre_layout::Ty::WORD;
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("branch requires a boolean")
    );
    let b = plan.bodies[1].as_mut().unwrap();
    let v = b
        .values
        .iter_mut()
        .flatten()
        .find(|i| matches!(i.action, imre_layout::Action::Handles))
        .unwrap();
    v.ty = imre_layout::Ty::BOOL;
    let caught = b
        .values
        .iter_mut()
        .flatten()
        .find(|i| matches!(i.action, imre_layout::Action::Exception))
        .unwrap();
    caught.action = imre_layout::Action::Handles;
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("exception filter")
    );
}

#[test]
fn dead_handler_needs_a_local_proof() {
    let p = program(
        "def read(x):\n try:\n  y=x\n except Exception:\n  return 2\n return y\nprint(read(1))",
    );
    let a = solve(&p, Integers::Python);
    let f = Func::new(1);
    let body = &p.function(f).body;
    let mut edges = 0;
    for v in body.values() {
        if let Unwind::Handler(e) = body.inst(v).unwind {
            assert!(matches!(body.op(v), Op::ReadLocal(_)));
            assert!(!a.frame(f).taken(e));
            assert!(!a.frame(f).live(body.target(e)));
            edges += 1;
        }
    }
    assert_eq!(edges, 1);
    imre_layout::lower(&p, &a).unwrap();
    let p = program(
        "def fail(x):\n try:\n  return 10//x\n except ArithmeticError:\n  return -1\nprint(fail(0))",
    );
    let mut a = solve(&p, Integers::Python);
    let body = &p.function(f).body;
    for v in body.values() {
        if let Unwind::Handler(e) = body.inst(v).unwind {
            a.frames[1].edges[e.index()] = false;
        }
    }
    assert!(
        imre_layout::lower(&p, &a)
            .unwrap_err()
            .message
            .contains("exceptional edge")
    );
}

#[test]
fn implicit_handler_observation_crosses_recursive_calls_only_when_needed() {
    let p = program(
        "import sys\ndef f(n):\n if n: return g(n-1)\n return sys.exception()\ndef g(n): return f(n)\ndef local():\n try: raise ValueError\n except Exception: return sys.exception()\nprint(f(3),local())",
    );
    let a = solve(&p, Integers::Python);
    assert!(a.frames[1].observes_handler());
    assert!(a.frames[2].observes_handler());
    assert!(!a.frames[3].observes_handler());
    assert_eq!(a.frames[3].result.kind(), Some(Kind::Exception));
}

#[test]
fn lexical_binding_cuts_ambient_dependency_even_inside_a_recursive_component() {
    let p = program(
        "import sys\ndef outer(n):\n try: raise KeyError\n except Exception: return inner(n)\ndef inner(n):\n if n: return outer(n-1)\n return sys.exception()\nprint(outer(3))",
    );
    let a = solve(&p, Integers::Python);
    assert!(!a.frames[0].observes_handler());
    assert!(!a.frames[1].observes_handler());
    assert!(a.frames[2].observes_handler());
    assert_eq!(
        a.calls.component(Func::at(1)),
        a.calls.component(Func::at(2))
    );
}

#[test]
fn class_guards_refine_both_edges_and_distinguish_exact_classes() {
    let p = program(
        "def f(x):\n if type(x) is int: return x+1\n if isinstance(x,int): return 20\n return 30\nfor obj in [True,1,'s']: print(f(obj))",
    );
    let a = solve(&p, Integers::Python);
    let f = a.frame(Func::at(1));
    let b = &p.function(Func::at(1)).body;
    let add = b
        .values()
        .find(|&v| b.op(v) == Op::Binary(Binary::Add))
        .unwrap();
    assert_eq!(f.fact(b.args(add)[0]).kind(), Some(Kind::Int));
    assert!(f.result.interval.min.is_some_and(|v| v == 2));
    assert_eq!(f.result.interval.max, Some(30));
}

#[test]
fn class_observations_enable_only_required_cursor_and_object_state() {
    use imre_layout::{Layout, Ty};
    let p = program(
        "x=object()\nprint(type(x).__name__)\ny=object()\nprint(y==object())\nit=iter(range(10))\nprint(next(it))\nother=iter(range(1,30,3))\nprint(type(other).__name__)",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    for payload in [Ty::WORD, Ty::ERASED] {
        assert!(
            plan.types
                .lookup(&Layout::Target(Kind::Object, payload))
                .is_some()
        );
    }
    let shapes = plan
        .types
        .rows()
        .filter_map(|(_, l)| {
            if let Layout::Iterator { class, .. } = l {
                Some(*class)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert!(shapes.contains(&None));
    assert!(shapes.contains(&Some(ClassShape::Range)));
    assert_eq!(a.cursor_classes.len(), 1);
}

#[test]
fn class_entries_publish_values_and_presence_independently() {
    let p = program(
        "import sys\nclass Base:\n x=2\nclass C(Base):\n fixed=1\n if len(sys.argv)>1:\n  x=3\n gone='temp'\n del gone\nprint(C.x,C().fixed)",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let c = Class::at(1);
    let x = p.names.find("x").unwrap();
    let fixed = Place::ClassMember(c, p.names.find("fixed").unwrap());
    let gone = Place::ClassMember(c, p.names.find("gone").unwrap());
    let optional = Place::ClassMember(c, x);
    assert!(!plan.needs_flag(fixed));
    assert!(plan.needs_flag(optional));
    assert_eq!(a.slot(optional).exact_int(), Some(3));
    assert!(!a.slot(optional).has(Kind::Unbound));
    assert_eq!(
        a.class_path(&p, c, x),
        [optional, Place::ClassMember(Class::at(0), x)]
    );
    assert!(!plan.slots.contains_key(&gone));
}

#[test]
fn class_body_only_guards_reads_that_can_be_absent() {
    let p = program("class C:\n first=4\n second=first\n third=second\nprint(C.third)");
    let body = &p.function(Program::ENTRY).body;
    assert!(!body.values().any(|v| body.op(v) == Op::IsUnbound));
    let a = solve(&p, Integers::Python);
    assert_eq!(
        a.slot(Place::ClassMember(
            Class::at(0),
            p.names.find("third").unwrap()
        ))
        .exact_int(),
        Some(4)
    );
}

#[test]
fn method_choices_bind_each_function_to_the_instance() {
    let p = program(
        "import sys\nclass A:\n if len(sys.argv)>1:\n  def f(self): return 1\n else:\n  def f(self): return 2\nbound=A().f\nprint(bound())",
    );
    let a = solve(&p, Integers::Python);
    let b = &p.function(Program::ENTRY).body;
    let method = b
        .values()
        .find(|&v| matches!(b.op(v),Op::Get(n) if p.name(n)=="f"))
        .unwrap();
    let targets = a
        .frame(Program::ENTRY)
        .fact(method)
        .kinds
        .as_slice()
        .unwrap();
    assert_eq!(targets.len(), 2);
    assert!(
        targets
            .iter()
            .all(|&k| matches!(k,Kind::Method(_,c) if c==Class::at(0)))
    );
    imre_layout::lower(&p, &a).unwrap();
}

fn list_modes(text: &str, mode: Integers) -> Vec<imre_layout::Bounds> {
    use imre_layout::Action;
    let p = program(text);
    let a = solve(&p, mode);
    let plan = imre_layout::lower(&p, &a).unwrap();
    plan.bodies[1]
        .as_ref()
        .unwrap()
        .values
        .iter()
        .flatten()
        .filter_map(|i| match i.action {
            Action::Index(b) | Action::SetIndex(b) => Some(b),
            _ => None,
        })
        .collect()
}

#[test]
fn relative_bounds_follow_repeats_and_nested_ranges() {
    use imre_layout::Bounds;
    let text = "def f(n):\n a=n*[1]\n for i in range(0,n,2):\n  a[i]=i\n for i in range(n-1,-1,-1):\n  for j in range(i-1,-1,-1):\n   if a[i]>a[j]: a[i]+=1\n for i in range(1,len(a)):\n  a[i-1]=a[i]\n return a\nf(2)\nf(10)";
    for mode in [Integers::Python, Integers::Wrap64] {
        assert_eq!(list_modes(text, mode), [Bounds::Forward; 7]);
    }
}

#[test]
fn related_lengths_must_refer_to_the_same_value() {
    use imre_layout::Bounds;
    for (init, limit, mutation) in [
        ("[1]*n", "m", ""),
        ("[1]*m", "n", ""),
        ("[1]*n", "n+1", ""),
        ("[1]*n", "n", "a.pop()"),
        ("([1] if n==2 else [])*n", "n", ""),
        ("[1]*n", "n", "n+=1"),
    ] {
        let text = format!(
            "def f(n,m):\n a={init}\n {mutation}\n for i in range({limit}):\n  a[i]=4\n return a\nf(2,9)\nf(9,2)"
        );
        for mode in [Integers::Python, Integers::Wrap64] {
            assert_eq!(list_modes(&text, mode), [Bounds::Checked], "{text}");
        }
    }
}

#[test]
fn a_postcondition_only_reaches_normal_dominated_copies() {
    use imre_layout::Bounds;
    for (check, expected) in [
        ("", Bounds::Checked),
        ("factorial(n)", Bounds::Forward),
        ("4>>n", Bounds::Forward),
        ("if flag: factorial(n)", Bounds::Checked),
        (
            "try: factorial(n)\n except ValueError: pass",
            Bounds::Checked,
        ),
        (
            "try: factorial(n)\n except ValueError: return 0",
            Bounds::Forward,
        ),
    ] {
        let text = format!(
            "from math import factorial\nfrom sys import argv\ndef f(n,flag):\n {check}\n a=[2]*n\n for i in range(n-1,-1,-1):\n  return a[i]\n return 0\nprint(f(int(argv[1]),len(argv)>2))"
        );
        assert_eq!(list_modes(&text, Integers::Wrap64), [expected], "{check}");
    }
}

#[test]
fn a_dominating_length_can_narrow_an_unbounded_index_before_layout() {
    use imre_layout::Bounds;
    let text = "from sys import argv\ndef f(n):\n a=[2]*n\n for i in range(n):\n  a[i]=7\n return a\nf(int(argv[1]))";
    assert_eq!(list_modes(text, Integers::Python), [Bounds::Forward]);
}

#[test]
fn successful_indices_refine_later_aliases_only() {
    use imre_layout::Bounds;
    for mode in [Integers::Python, Integers::Wrap64] {
        let text =
            "from sys import argv\ndef f(i):\n a=[1,2,3]\n v=a[i]\n return a[i]+v\nf(int(argv[1]))";
        assert_eq!(list_modes(text, mode), [Bounds::Checked, Bounds::Either]);
        let text = "from sys import argv\ndef f(i):\n a=[1,2,3]\n try: v=a[i]\n except IndexError: return a[i]\n return v\nf(int(argv[1]))";
        assert_eq!(list_modes(text, mode), [Bounds::Checked, Bounds::Checked]);
    }
}

#[test]
fn conditional_update_needs_an_available_load_and_identical_join() {
    for mode in [Integers::Python, Integers::Wrap64] {
        for (suite, choice) in [
            ("if a[0]>2: a[0]=7", Some(true)),
            ("if a[0]>2: pass\n else: a[0]=7", Some(false)),
            ("if a[0]>2: a[1]=7", None),
            ("if a[0]>2:\n  other=9\n  a[0]=7", None),
            ("if a[0]>2:\n  print(other)\n  a[0]=7", None),
            ("if a[0]>2: a[0]=3//other", None),
            ("x=a[0]\n a[0]=4\n if x>2: a[0]=7", None),
            ("try:\n  if a[0]>2: a[0]=7\n except IndexError: pass", None),
        ] {
            let p = program(&format!(
                "def f(a,other):\n {suite}\n return a[0]+other\nprint(f([1,2],0),f([3,4],1))"
            ));
            let a = solve(&p, mode);
            let mut plan = imre_layout::lower(&p, &a).unwrap();
            assert_eq!(
                plan.store_choices.len(),
                usize::from(choice.is_some()),
                "{suite}"
            );
            if let Some(when_true) = choice {
                let (&store, proof) = plan.store_choices.iter_mut().next().unwrap();
                assert_eq!(proof.when_true, when_true);
                proof.previous = store.value;
                assert!(
                    imre_layout::check(&plan)
                        .unwrap_err()
                        .message
                        .contains("conditional store")
                );
            }
        }
    }
}

#[test]
fn lazy_function_channels_and_abi_are_independent() {
    use imre_layout::{Layout, Traversal, Ty};
    let p = program(
        "def gen(n):\n x=yield n\n print(x)\n return 'done'\ng=gen(9)\nprint(next(g))\ng.send(True)",
    );
    let f = Func::new(1);
    let a = solve(&p, Integers::Python);
    assert_eq!(a.frame(f).result.kind(), Some(Kind::Str));
    assert_eq!(a.slot(Place::Yielded(f)).exact_int(), Some(9));
    let sent = a.slot(Place::Sent(f));
    assert!(sent.has(Kind::None) && sent.has(Kind::Bool));
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    let g = &plan.generators[&f];
    assert_eq!((g.item, g.completion), (Ty::WORD, Ty::TEXT));
    assert!(matches!(plan.types.get(g.sent), Layout::Variant(_)));
    assert!(
        matches!(plan.types.get(plan.body(f).result), Layout::Iterator {
        source: Traversal::Generator(target), item: Ty::WORD, ..
    } if *target==f)
    );
    let gen_plan = plan.generators.get_mut(&f).unwrap();
    gen_plan.fields = Box::default();
    assert!(imre_layout::check(&plan).is_err());
}

#[test]
fn suspended_arguments_and_locals_escape_the_current_machine_stack() {
    let p = program(
        "def values(a):\n b=[2]\n yield 1\n yield a[0]+b[0]\ndef make():\n x=[9]\n return values(x)\nprint(sum(make()))",
    );
    let a = solve(&p, Integers::Python);
    let mut seen = 0;
    for (&s, e) in &a.exposure {
        if a.value(s).kind() == Some(Kind::List) {
            seen += 1;
            assert!(e.stored && e.carried && !e.frame_local());
            assert!(e.destination.is_none());
        }
    }
    assert_eq!(seen, 2);
    let mut a = a;
    let f = Func::new(1);
    assert!(!a.frame(f).suspensions[0].saved.is_empty());
    a.frames[f.index()].suspensions[0].saved.clear();
    assert!(imre_layout::lower(&p, &a).is_err());
}

#[test]
fn ambient_error_flows_to_the_consumer_not_the_factory() {
    let p = program(
        "import sys\ndef values():\n print(sys.exception())\n yield 1\ndef make(): return values()\ndef run(it):\n for i,x in enumerate(it): print(i,x)\nrun(make())",
    );
    let a = solve(&p, Integers::Python);
    let f = Func::new(1);
    assert!(a.frame(f).observes_handler());
    assert!(!a.frame(Func::new(2)).observes_handler());
    let consume = a.frame(Func::new(3));
    assert!(consume.observes_handler());
    assert_eq!(consume.resumes.len(), 1);
    assert!(consume.resumes.values().all(|targets| targets.contains(&f)));
    assert!(imre_layout::lower(&p, &a).is_ok());
}

#[test]
fn delegated_transport_separates_item_send_and_completion() {
    use imre_layout::{Action, Layout, Ty};
    let p = program(
        "def child():\n x=yield 1\n print(x)\n return 'done'\ndef parent():\n return (yield from child())\ng=parent()\nprint(next(g))\ng.send(False)",
    );
    let child = Func::new(1);
    let parent = Func::new(2);
    for policy in [Integers::Python, Integers::Wrap64] {
        let a = solve(&p, policy);
        assert!(a.slot(Place::Sent(child)).has(Kind::Bool));
        assert_eq!(a.slot(Place::Yielded(parent)).exact_int(), Some(1));
        assert!(a.frame(parent).result.has(Kind::Str) && a.frame(parent).result.has(Kind::None));
        assert_eq!(a.frame(parent).resumes.len(), 3);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let code = &p.function(parent).body;
        let op = code
            .values()
            .find(|&v| code.op(v) == Op::Delegate(Resume::Send))
            .unwrap();
        let Layout::Step { item, completion } = *plan.types.get(plan.body(parent).ty(op)) else {
            panic!()
        };
        assert_eq!(item, Ty::WORD);
        assert!(matches!(plan.types.get(completion), Layout::Variant(_)));
        let inst = plan.bodies[parent.index()].as_mut().unwrap().values[op.index()]
            .as_mut()
            .unwrap();
        inst.action = Action::Delegate(Resume::Throw);
        assert!(
            imre_layout::check(&plan)
                .unwrap_err()
                .message
                .contains("channel mismatch")
        );
    }
}

#[test]
fn exhaustion_is_distinct_from_a_yielded_none() {
    use imre_layout::Ty;
    let p = program(
        "def empty():\n if False: yield 1\n return 4\ndef actual():\n yield None\nnext(empty(),8)\nnext(actual(),8)",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    assert_eq!(plan.generators[&Func::new(1)].item, Ty::ERASED);
    assert_eq!(plan.generators[&Func::new(2)].item, Ty::NONE);
    assert!(a.slot(Place::Yielded(Func::new(1))).bottom());
    assert!(a.slot(Place::Yielded(Func::new(2))).has(Kind::None));
}

#[test]
fn inherited_methods_use_the_access_owner_without_storing_an_instance() {
    use imre_layout::{Action, Layout, Ty};
    let p = program(
        "class Root:\n @classmethod\n def who(cls): return cls\n @staticmethod\n def same(n): return n\nclass Child(Root): pass\nf = Child().who\nprint(f() is Child, Child.same(4))",
    );
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let main = &p.function(Program::ENTRY).body;
    let caller = plan.body(Program::ENTRY);
    let mut seen = (false, false);
    for v in main.values() {
        let Op::Get(n) = main.op(v) else { continue };
        let result = caller.ty(v);
        match (p.name(n), plan.types.get(result)) {
            ("who", Layout::Target(Kind::BoundClass(_, owner), Ty::ERASED)) => {
                assert_eq!(p.name(p.class(*owner).name), "Child");
                assert_eq!(
                    *plan.types.get(plan.types.receiver(result)),
                    Layout::Target(Kind::Class(*owner), Ty::ERASED)
                );
                seen.0 = true;
            }
            ("same", Layout::Target(Kind::Function(_), Ty::ERASED)) => seen.1 = true,
            _ => panic!("unexpected lookup result {:?}", plan.types.get(result)),
        }
        let Action::Lookup { candidates, .. } = &caller.inst(v).action else {
            panic!("missing lookup")
        };
        let [Place::ClassMember(defining, _)] = &**candidates else {
            panic!("missing source member")
        };
        assert_eq!(p.name(p.class(*defining).name), "Root");
    }
    assert_eq!(seen, (true, true));
}

#[test]
fn raw_descriptors_do_not_bind_from_instance_storage() {
    let p = program(
        "class A: pass\ndef run(n): return n\na = A()\na.s = staticmethod(run)\na.c = classmethod(run)\nprint(a.s(1), type(a.c).__name__)",
    );
    let a = solve(&p, Integers::Python);
    let main = &p.function(Program::ENTRY).body;
    let mut values = Vec::new();
    for v in main.values() {
        if let Op::Get(n) = main.op(v)
            && matches!(p.name(n), "s" | "c")
        {
            values.push(a.frame(Program::ENTRY).fact(v).kind().unwrap());
        }
    }
    assert!(matches!(
        &values[..],
        [Kind::StaticMethod(_), Kind::ClassMethod(_)]
    ));
    imre_layout::lower(&p, &a).unwrap();
}

#[test]
fn only_property_environments_need_a_native_payload() {
    use imre_layout::Ty;
    for (text, erased) in [
        (
            "class C:\n @property\n def x(self): return 4\nprint(C.x.fset is None)",
            true,
        ),
        (
            "def make(k):\n class C:\n  @property\n  def x(self): return k\n return C\nC=make(2)\nprint(C.x.fset is None)",
            false,
        ),
    ] {
        let p = program(text);
        let a = solve(&p, Integers::Python);
        let (slot, id) = a
            .property(&p, Class::at(0), p.names.find("x").unwrap())
            .unwrap();
        let plan = imre_layout::lower(&p, &a).unwrap();
        let shape = plan.types.property_shape(id).unwrap();
        assert_eq!(shape.payload == Ty::ERASED, erased);
        assert_eq!(plan.types.payload(plan.slot(slot)), shape.payload);
        assert_eq!(shape.fields[Accessor::Set.index()], Ty::NONE);
        assert_eq!(shape.fields[Accessor::Delete.index()], Ty::NONE);
    }
}

#[test]
fn implicit_property_access_cannot_reach_direct_storage() {
    for op in ["print(a.x)", "a.x = 5", "del a.x"] {
        let p = program(&format!(
            "class A:\n @property\n def x(self): return 4\na=A()\n{op}"
        ));
        let a = solve(&p, Integers::Python);
        let Err(problem) = imre_layout::lower(&p, &a) else {
            panic!("bypassed property in {op}")
        };
        assert!(problem.message.contains("property"), "{problem:?}");
    }
}

#[test]
fn property_name_storage_requires_publication_and_observation() {
    use imre_layout::Ty;
    for (body, observed, cell) in [
        ("p=make()\nprint(p.__name__)", false, false),
        (
            "p=make()\nclass A: x=p\nprint(A.x.fget is read)",
            false,
            false,
        ),
        ("p=make()\nclass A: x=p\nprint(A.x.__name__)", true, false),
        (
            "p=make()\nq=make()\nclass A: x=p\nprint(q.__name__)",
            true,
            true,
        ),
    ] {
        let p = program(&format!(
            "def read(self): return 4\ndef make(): return property(read)\n{body}"
        ));
        let a = solve(&p, Integers::Python);
        let plan = imre_layout::lower(&p, &a).unwrap();
        let (id, info) = a.properties.iter().next().unwrap();
        assert_eq!(info.tracks_name(), observed, "{body}");
        let shape = plan.types.property_shape(id).unwrap();
        assert_eq!(shape.name_cell.is_some(), cell, "{body}");
        assert_eq!(shape.payload != Ty::ERASED, cell, "{body}");
    }
}

#[test]
fn erased_transport_still_typechecks_native_consumers() {
    use imre_layout::Ty;
    let mut text = String::from("def keep(x):\n print(1)\n return x\n");
    for i in 0..24 {
        text.push_str(&format!("@keep\ndef f{i}():return {i}\n"));
    }
    text.push_str("print(f7(), f23())");
    let p = program(&text);
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    let f = Func::new(1);
    let arg = p.function(f).body.params(Body::ENTRY)[0];
    assert_eq!(a.frame(f).erased_return(), Some(arg));
    assert_eq!(plan.body(f).ty(arg), Ty::ERASED);
    assert_eq!(plan.body(f).result, Ty::ERASED);
}

#[test]
fn completion_visibility_is_independent_of_payload_demand() {
    for (expr, exposed) in [
        ("next(it)", true),
        ("it.__next__()", true),
        ("next(enumerate(it))", true),
        ("next(zip([1,2],it))", true),
        ("next(it,0)", false),
        ("next(enumerate(it),0)", false),
        ("list(it)", false),
    ] {
        let p = program(&format!(
            "def gen():\n yield 1\n return 77\nit=gen()\n{expr}"
        ));
        let a = solve(&p, Integers::Python);
        assert_eq!(
            a.raised_completions.contains(&Func::new(1)),
            exposed,
            "{expr}"
        );
        assert!(!a.memory.contains_key(&Place::StopValue), "{expr}");
        let plan = imre_layout::lower(&p, &a).unwrap();
        assert!(plan.stop_value.is_none());
    }
}

#[test]
fn a_live_value_read_tracks_later_producers_and_rejects_a_missing_payload_layout() {
    let p = program(
        "def g():\n yield 1\n return 42\ndef observe(err):\n print(err.value)\nobserve(StopIteration())\ntry:\n next(enumerate(g()))\nexcept StopIteration as e:\n observe(e)\n",
    );
    let a = solve(&p, Integers::Python);
    let value = a.slot(Place::StopValue);
    assert!(value.has(Kind::None) && value.has(Kind::Int));
    assert_eq!(value.interval.single(), Some(42));
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    assert!(matches!(
        plan.types.get(plan.stop_value.take().unwrap()),
        imre_layout::Layout::Variant(_)
    ));
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("missing StopIteration.value layout")
    );
}

#[test]
fn adapter_terminal_layouts_are_per_consumer_and_skip_unused_drives() {
    let p = program(
        "def first():\n yield 1\n return 5\ndef second():\n yield 1\n return 'text'\ndef outer():\n x=yield from enumerate(first())\n y=yield from enumerate(second())\n print(x,y)\n yield from zip(first(),second())\nlist(outer())",
    );
    let a = solve(&p, Integers::Python);
    assert!(a.raised_completions.is_empty());
    assert!(!a.memory.contains_key(&Place::StopValue));
    let facts: Vec<_> = a
        .memory
        .iter()
        .filter_map(|(k, f)| matches!(k, Place::Completed(_)).then_some(f))
        .collect();
    assert_eq!(facts.len(), 2);
    assert!(
        facts
            .iter()
            .all(|f| f.has(Kind::None) && (f.has(Kind::Int) ^ f.has(Kind::Str)))
    );
    let plan = imre_layout::lower(&p, &a).unwrap();
    let paths = plan.terminal_paths();
    assert_eq!(paths.len(), 4);
    assert_eq!(
        paths
            .iter()
            .map(|&(_, dst)| dst)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2
    );
}

#[test]
fn source_docs_are_metadata_and_clean_reads_do_not_require_storage() {
    let p = program(
        "' module'\ndef f():\n ' summary\\n' '   body\\n   '\n return 3\nprint(f.__doc__,__doc__)",
    );
    let f = Func::new(1);
    assert_eq!(p.name(p.docstring(Program::ENTRY).unwrap()), "module");
    assert_eq!(p.name(p.docstring(f).unwrap()), "summary\nbody\n");
    let body = &p.function(f).body;
    assert!(!body.values().any(|v| matches!(body.op(v), Op::Str(_))));
    let a = solve(&p, Integers::Python);
    let plan = imre_layout::lower(&p, &a).unwrap();
    assert!(plan.environment(f).is_none());
    assert!(
        !plan
            .slots
            .keys()
            .any(|k| matches!(k, Place::FunctionField(..)))
    );
}

#[test]
fn repeated_function_writes_need_one_typed_key_per_environment() {
    let p = program(
        "def mk(n):\n def inc(x):return x+n\n inc.tag=n\n return inc\na=mk(1)\nb=mk(2)\nprint(a.tag,b.tag)",
    );
    let a = solve(&p, Integers::Python);
    let f = Func::new(2);
    let key = Place::FunctionField(f, p.names.find("tag").unwrap());
    let mut plan = imre_layout::lower(&p, &a).unwrap();
    assert!(
        matches!(plan.types.get(plan.environment(f).unwrap()),imre_layout::Layout::Environment(owner) if *owner==f)
    );
    assert_eq!(plan.slot(key), imre_layout::Ty::WORD);
    plan.slots.remove(&key);
    assert!(
        imre_layout::check(&plan)
            .unwrap_err()
            .message
            .contains("missing function field")
    );
}

#[test]
fn document_references_must_be_valid_source_definitions() {
    let mut p = program("def f():\n 'doc'\n return 2\n");
    let doc = p.docstring(Func::new(1)).unwrap();
    p.docstrings.insert(Func::new(u32::MAX), doc);
    assert!(verify(&p).unwrap_err().contains("invalid docstring"));
}

#[test]
fn only_unanimous_literal_products_prove_a_comparison() {
    for (body, expected) in [
        ("('a' if i else 'z') == 'm'", Some(false)),
        ("('a' if i else 'z') in ('b', 'm')", Some(false)),
        ("('a' if i else 'z') not in ('b', 'm')", Some(true)),
        ("('a' if i else 'z') in ('z', 'm')", None),
        ("'z' in ('z', 'a' if i else 'b')", Some(true)),
        ("b'b' in (b'z', b'a' if i else b'b')", None),
        ("'x' not in ()", Some(true)),
        ("('a' if i else 'z') < 'm'", None),
        ("('a' if i else 'z') == 'a'", None),
        ("('a' if i else 'z') != ('β' if j else 'λ')", Some(true)),
        ("('a' if i else 'z') != ('β' if j else 'a')", None),
        ("(b'a' if i else b'z') < (b'1' if j else b'2')", Some(false)),
        ("(b'a' if i else b'z') <= b'z'", Some(true)),
        ("('a' if i else ('b' if j else 'c')) == 'd'", None),
        ("('a' if i else 'z') is ('a' if j else 'z')", None),
    ] {
        let p = program(&format!(
            "def f(i,j): return {body}\nprint(f(1,0),f(0,1))\n"
        ));
        let a = solve(&p, Integers::Python);
        assert_eq!(a.frames[1].result.truth(), expected, "{body}");
    }
}

#[test]
fn stable_size_allows_escaping_lists_but_never_reallocation_of_interior_data() {
    use imre_layout::{Action, Allocation};
    let p = program(
        "def grow(x): x.append(42)\na=list(range(100))\nb=a[:7]\nc=a[::2]\nretained=[b,c]\ngrow(c)\nb[0]=12\nprint(retained)\n",
    );
    for mode in [Integers::Python, Integers::Wrap64] {
        let a = solve(&p, mode);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let slices: Vec<_> = plan.bodies[0]
            .as_mut()
            .unwrap()
            .values
            .iter_mut()
            .flatten()
            .filter(|i| matches!(i.action, Action::Section(_)))
            .collect();
        let [fixed, growing]: [_; 2] = slices.try_into().ok().unwrap();
        assert_eq!(fixed.allocation, Allocation::Packed);
        assert_eq!(growing.allocation, Allocation::None);
        growing.allocation = Allocation::Packed;
        assert!(
            imre_layout::check(&plan)
                .unwrap_err()
                .message
                .contains("packed list")
        );
    }
}

#[test]
fn list_width_and_reservation_have_independent_proofs() {
    use imre_layout::{Action, Extent, Hint, Layout, Ty, WordStorage::*};
    for (src, width, hint) in [
        (
            "a=[i for i in range(256)]\na[0]=255",
            Some(U8),
            Hint::DenseRange,
        ),
        ("a=[i for i in range(-128,128)]", Some(I8), Hint::DenseRange),
        (
            "a=[i for i in range(128) if i%2]",
            Some(U8),
            Hint::WordRange,
        ),
        (
            "a=[0 for i in range(80)]\nb=a\nb.append(256)",
            Some(U16),
            Hint::DenseRange,
        ),
        (
            "a=[0 for i in range(80)]\nb=a\nb[1]=-129",
            Some(I16),
            Hint::DenseRange,
        ),
        (
            "a=[0 for i in range(80)]\nb=a\nb[1]=2**32-1",
            Some(U32),
            Hint::DenseRange,
        ),
        (
            "a=[0 for i in range(80)]\nb=a\nb[3]=-2**31",
            Some(I32),
            Hint::DenseRange,
        ),
        (
            "a=[0 for i in range(80)]\nb=a\nb.append(2**32)",
            None,
            Hint::DenseRange,
        ),
    ] {
        let p = program(src);
        let a = solve(&p, Integers::Python);
        let mut plan = imre_layout::lower(&p, &a).unwrap();
        let inst = plan.bodies[0]
            .as_mut()
            .unwrap()
            .values
            .iter_mut()
            .flatten()
            .find(|inst| matches!(inst.action, Action::ListBuilder(_)))
            .unwrap();
        assert_eq!(
            *plan.types.get(inst.ty),
            Layout::List(Ty::WORD, width.map_or(Extent::Resizable, Extent::Narrow)),
            "{src}"
        );
        assert!(
            matches!(inst.action,Action::ListBuilder(h) if h==hint),
            "{src} {:?}",
            inst.action
        );
        if hint == Hint::WordRange {
            inst.action = Action::ListBuilder(Hint::DenseRange);
            assert!(
                imre_layout::check(&plan)
                    .unwrap_err()
                    .message
                    .contains("hint")
            );
        }
    }
}

#[test]
fn native_base_precedence_and_storage_are_independent() {
    let p =
        program("class Tag: pass\nclass A(Tag, ValueError, LookupError): pass\nclass B(A): pass\n");
    let a = solve(&p, Integers::Python);
    let named = |n| Kind::Class(Class::new(n));
    let h = &a.hierarchy;
    assert!(h.exception_matches(named(2), named(0)));
    assert!(!h.is_exception(named(0)));
    assert!(h.is_exception(named(1)));
    assert!(h.exception_matches(
        named(2),
        Kind::Native(Builtin::Error(ErrorClass::LookupError))
    ));
    assert!(h.exception_matches(
        named(2),
        Kind::Native(Builtin::Error(ErrorClass::ValueError))
    ));
    assert!(!h.exception_matches(named(2), Kind::Native(Builtin::Error(ErrorClass::KeyError))));
    for (bases, why) in [
        (
            "OSError, AttributeError",
            "incompatible native instance layouts",
        ),
        (
            "Exception, KeyError",
            "inconsistent method resolution order",
        ),
        ("ValueError, ValueError", "duplicate base"),
    ] {
        let p = program(&format!("class Bad({bases}): pass\n"));
        let a = analyze(&p, Policy::default()).unwrap();
        assert!(
            a.issues.iter().any(|issue| issue.message.contains(why)),
            "{:?}",
            a.issues
        );
    }
}

#[test]
fn widened_record_origins_keep_aliases_and_spare_independent_allocations() {
    let mut text = String::from(
        "class A: pass\nclass B: pass\ndef independent(): return len([1,2])\ndef build(): return [",
    );
    for _ in 0..21 {
        text.push_str("A(),B(),");
    }
    text.push_str("]\nprint(len(build()),independent())");
    let p = program(&text);
    let a = solve(&p, Integers::Python);
    let outer = a.frame(Func::new(2)).result.sites.only().unwrap();
    assert!(a.slot(Place::Element(outer)).sites.as_slice().is_none());
    let mut objects = 0;
    let mut local = 0;
    for (&site, e) in &a.exposure {
        match a.value(site).kind() {
            Some(Kind::Record(_)) => {
                objects += 1;
                assert!(e.stored && !e.frame_local());
            }
            Some(Kind::List) if site.function == Func::new(1) => {
                local += 1;
                assert!(e.frame_local(), "{e:?}");
            }
            _ => {}
        }
    }
    assert_eq!((objects, local), (42, 1));
    imre_layout::lower(&p, &a).unwrap();
}

#[test]
fn loss_of_origins_in_a_structural_container_remains_conservative() {
    let mut text = String::from("def build(): return [");
    for _ in 0..21 {
        text.push_str("[1],");
    }
    text.push_str("]\nprint(len(build()))");
    let p = program(&text);
    let a = solve(&p, Integers::Python);
    let outer = a.frame(Func::new(1)).result.sites.only().unwrap();
    assert!(a.slot(Place::Element(outer)).sites.as_slice().is_none());
    for (&site, e) in &a.exposure {
        if site != outer && a.value(site).kind() == Some(Kind::List) {
            assert!(e.unknown);
        }
    }
}
