use imre_frontend::Session;
use imre_ir::*;

fn source(text: &str) -> Source {
    Source {
        name: "sample.py".into(),
        text: text.into(),
    }
}

fn checked(text: &str) -> Program {
    let p = Session::new().unwrap().compile(source(text)).unwrap();
    verify(&p).unwrap();
    for f in &p.functions {
        for v in f.body.values() {
            if let Op::Unsupported(reason) = f.body.op(v) {
                panic!(
                    "unexpected unsupported op {} at {:?}",
                    p.name(reason),
                    f.body.span(v)
                );
            }
        }
    }
    p
}

#[test]
fn branch_join_is_demand_driven() {
    let p = checked("def f(x):\n if x:\n  a=1\n  dead=1\n else:\n  a=2\n  dead=3\n return a\n");
    let b = &p.functions[1].body;
    assert_eq!(
        b.blocks()
            .filter(|&bb| bb != Body::ENTRY)
            .map(|bb| b.params(bb).len())
            .sum::<usize>(),
        1
    );
}

#[test]
fn loop_carries_possibly_unbound_target_and_separate_break() {
    let p = checked(
        "def f(n):\n for i in range(n):\n  if i==1: continue\n  if i==5: break\n else:\n  print(n)\n return i\n",
    );
    let b = &p.functions[1].body;
    assert!(
        b.values()
            .any(|v| matches!(b.op(v), Op::Unbound(s) if p.name(s)=="i"))
    );
    assert!(b.values().any(|v| b.op(v) == Op::Advance));
    let graph = verify_body(b).unwrap();
    assert!(b.blocks().any(|bb| graph.incoming(bb).len() == 3));
    assert!(b.blocks().any(|bb| graph.incoming(bb).len() == 2));
}

#[test]
fn global_writes_are_distinct_from_a_matching_local() {
    let p = checked("x=3\ndef f():\n global x\n x+=2\ndef g(x):\n return x\nf()\nprint(g(x))\n");
    let store_count = |i: usize| {
        let b = &p.functions[i].body;
        b.values()
            .filter(|&v| matches!(b.op(v), Op::StoreGlobal(_)))
            .count()
    };
    assert_eq!((store_count(0), store_count(1), store_count(2)), (1, 1, 0));
}

#[test]
fn chained_compare_and_augmented_subscript_call_once() {
    let p = checked("def f(x, g, h):\n if 2 < g() < 9 and x:\n  x[h()] += g()\n return x\n");
    let b = &p.functions[1].body;
    assert_eq!(b.values().filter(|&v| b.op(v) == Op::Call).count(), 3);
    let read = b.values().find(|&v| b.op(v) == Op::Index).unwrap();
    let write = b.values().find(|&v| b.op(v) == Op::SetIndex).unwrap();
    assert_eq!(b.args(read), &b.args(write)[..2]);
}

#[test]
fn session_sees_same_size_edits_and_syntax_recovery() {
    let mut db = Session::new().unwrap();
    for text in ["14", "35", "35", "26"] {
        let p = db.compile(source(text)).unwrap();
        verify(&p).unwrap();
        let b = &p.functions[0].body;
        assert!(
            b.values()
                .any(|v| matches!(b.op(v), Op::Int(n) if p.name(n)==text))
        );
    }
    assert!(db.compile(source("def f(")).is_err());
    assert!(db.compile(source("return 1")).is_err());
    verify(&db.compile(source("def f(): return 1")).unwrap()).unwrap();
}

#[test]
fn method_defaults_keywords_and_return_loops() {
    let p = checked(
        "class Node:\n def walk(self, flag=True):\n  while flag:\n   if self.x: return self.walk(flag=False)\n  else: return self\n",
    );
    assert_eq!(p.classes[0].methods[0].1, Func::new(1));
    assert_eq!(p.name(p.functions[1].defaults[0]), "flag");
    assert_eq!(p.keywords[0], p.functions[1].defaults);
}

#[test]
fn utf8_spans_cover_the_original_source() {
    let text = "π='𝕒'\nprint(π)\n";
    let p = checked(text);
    let body = &p.functions[0].body;
    let literal = body
        .values()
        .find(|&v| matches!(body.op(v), Op::Str(_)))
        .unwrap();
    assert_eq!(&text[body.span(literal).range()], "'𝕒'");
    assert_eq!(p.files[0].position(body.span(literal).start), (1, 3));
}

#[test]
fn comprehension_iteration_is_scoped_and_reuses_the_for_protocol() {
    let p = checked("def f(i):\n return [j*i for i in range(i) for j in range(i) if j], i\n");
    let b = &p.functions[1].body;
    assert_eq!(b.values().filter(|&v| b.op(v) == Op::Advance).count(), 2);
    let returned = b.values().find(|&v| b.op(v) == Op::Tuple).unwrap();
    assert_eq!(b.args(b.args(returned)[1]), b.params(Body::ENTRY));
}

#[test]
fn scope_edits_change_module_storage_without_spilling_shadowed_names() {
    let mut session = Session::new().unwrap();
    for (param, body, shared) in [
        ("x", "return x", false),
        ("", "return x", true),
        ("x", "def inner(): return x\n return inner", false),
        ("", "global x\n x = 2", true),
        ("", "return 3", false),
    ] {
        let text = format!("x=1\ndef outer({param}):\n {body}\n");
        let p = session.compile(source(&text)).unwrap();
        verify(&p).unwrap();
        let module = &p.function(Program::ENTRY).body;
        assert_eq!(
            module
                .values()
                .any(|v| matches!(module.op(v), Op::StoreGlobal(name) if p.name(name)=="x")),
            shared,
            "{text}"
        );
    }
}
