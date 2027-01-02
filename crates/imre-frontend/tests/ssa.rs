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
    assert_eq!(p.name(p.classes[0].members[0]), "walk");
    let body = &p.functions[0].body;
    let def = body
        .values()
        .find(|&v| matches!(body.op(v), Op::Class(_)))
        .unwrap();
    assert_eq!(body.op(body.args(def)[0]), Op::Function(Func::new(1)));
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

#[test]
fn edited_module_and_search_result_invalidate_the_right_bindings() {
    use imre_analysis::{Place, analyze};
    let mut session = Session::new().unwrap();
    let app = source("from pkg import value\nprint(value)");
    session
        .update("pkg/__init__.py", "from .inner import value")
        .unwrap();
    session.update("pkg/inner.pyi", "value: int").unwrap();
    let p = session.compile(app.clone()).unwrap();
    let a = analyze(&p, Policy::default()).unwrap();
    assert!(!a.issues.is_empty(), "a stub cannot supply a runtime value");
    for n in [11, 22, 11] {
        session
            .update("pkg/inner.py", &format!("value = {n}"))
            .unwrap();
        let p = session.compile(app.clone()).unwrap();
        verify(&p).unwrap();
        let a = analyze(&p, Policy::default()).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        assert_eq!(p.files.len(), 3);
        let pkg = p.modules[&p.names.find("pkg").unwrap()];
        let value = p.names.find("value").unwrap();
        assert_eq!(a.slot(Place::Global(pkg.file, value)).exact_int(), Some(n));
    }
    session.update("pkg/__init__.py", "value=3").unwrap();
    let p = session.compile(app).unwrap();
    assert_eq!(p.files.len(), 2);
    assert!(p.names.find("pkg.inner").is_none());
}

#[test]
fn dormant_module_syntax_does_not_force_a_runtime_initializer() {
    let mut session = Session::new().unwrap();
    session.update("unused.py", "print(unknown())").unwrap();
    let p = session
        .compile(source("if False:\n import unused\nprint(2)"))
        .unwrap();
    let a = imre_analysis::analyze(&p, Policy::default()).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    let u = p.modules[&p.names.find("unused").unwrap()];
    assert!(!a.frame(u.init).reachable());
}

#[test]
fn registry_capabilities_follow_edits_without_spilling_argv_users() {
    let mut session = Session::new().unwrap();
    for (query, visible) in [
        ("print(len(sys.argv))", false),
        ("print(sys.modules[__name__].x)", true),
        ("from sys import modules as registry", true),
        ("print(sys.argv[0])", false),
    ] {
        let p = session
            .compile(source(&format!("import sys\nx = 4\n{query}")))
            .unwrap();
        verify(&p).unwrap();
        let body = &p.function(Program::ENTRY).body;
        assert_eq!(
            body.values()
                .any(|v| matches!(body.op(v),Op::StoreGlobal(n) if p.name(n)=="x")),
            visible,
            "{query}"
        );
    }
}

#[test]
fn ty_assigns_dead_yields_and_nested_generators_to_the_right_scope() {
    let p = checked(
        "def outer(x):\n def inner():\n  return x\n  yield 1\n return inner\nf=lambda n:(yield n)\n",
    );
    let found = |name: &str| {
        p.functions
            .iter()
            .find(|fun| p.name(fun.name) == name)
            .unwrap()
            .body
            .is_generator()
    };
    assert!(!found("outer"));
    assert!(found("outer.<locals>.inner"));
    assert!(found("<lambda>"));
    assert!(!p.function(Program::ENTRY).body.is_generator());
}

#[test]
fn exception_and_close_resume_at_the_original_cleanup() {
    let p = checked("def values(x):\n try:\n  a=yield x\n  yield\n finally:\n  print(x)\n");
    let b = &p.functions[1].body;
    let g = verify_body(b).unwrap();
    let points = g.suspensions(b, |_| true);
    assert_eq!(points.len(), 2);
    for point in points {
        let Term::Yield {
            resume,
            throw,
            close,
            ..
        } = b.term(point.block)
        else {
            unreachable!()
        };
        assert_ne!(throw, close);
        assert!(b.ops(b.target(resume)).iter().any(|&v| b.op(v) == Op::Sent));
        let target = |e| match b.term(b.target(e)) {
            Term::Raise {
                handler: Some(h), ..
            } => b.target(h),
            _ => panic!("missing cleanup"),
        };
        assert_eq!(target(throw), target(close));
        assert!(point.saved.contains(&b.params(Body::ENTRY)[0]));
    }
}

#[test]
fn delegation_evaluates_once_and_keeps_the_cursor_live() {
    let p =
        checked("def relay(f):\n try:\n  return (yield from f())\n finally:\n  print('outer')\n");
    let b = &p.functions[1].body;
    let g = verify_body(b).unwrap();
    let all = |op| {
        b.values()
            .filter(move |&v| b.op(v) == op)
            .collect::<Vec<_>>()
    };
    assert_eq!(all(Op::Iter).len(), 1);
    let it = all(Op::Iter)[0];
    assert_eq!(b.op(b.args(it)[0]), Op::Call);
    for op in [
        Op::Delegate(Resume::Send),
        Op::Delegate(Resume::Throw),
        Op::CloseDelegate,
    ] {
        let sites = all(op);
        assert_eq!(sites.len(), 1);
        assert_eq!(b.args(sites[0])[0], it);
        assert!(matches!(b.inst(sites[0]).unwind, Unwind::Handler(_)));
    }
    assert_eq!(all(Op::Completion).len(), 2);
    let points = g.suspensions(b, |_| true);
    assert_eq!(points.len(), 1);
    assert!(points[0].saved.contains(&it));
}

#[test]
fn builtin_shortcut_tracks_edits_to_nested_writes() {
    let mut session = Session::new().unwrap();
    for (statement, conditional) in [
        ("return len", false),
        ("global len\n if x:\n  def len(a): return 42", true),
        ("global len\n return len", false),
        ("global len\n del len", true),
        ("len = 1", false),
    ] {
        let text =
            format!("def read(): return len('abc')\ndef change(x):\n {statement}\nprint(read())\n");
        let p = session.compile(source(&text)).unwrap();
        verify(&p).unwrap();
        let body = &p.function(Func::new(1)).body;
        let lookup = body
            .values()
            .find(|&v| matches!(body.op(v),Op::LoadGlobal(n) if p.name(n)=="len"));
        assert_eq!(lookup.is_some(), conditional, "{statement}");
        if let Some(v) = lookup {
            assert!(matches!(
                body.op(body.args(v)[0]),
                Op::Builtin(Builtin::Len)
            ));
        }
    }
}

#[test]
fn wildcard_demand_and_order_follow_dependency_edits() {
    use imre_analysis::{Place, analyze};
    let mut session = Session::new().unwrap();
    let app = source("from api import *");
    for (sequence, want) in [
        ("['y','_z','x','x']", vec!["y", "_z", "x", "x"]),
        ("('x','y','_z')", vec!["x", "y", "_z"]),
        ("[]", vec![]),
    ] {
        session
            .update("api.py", &format!("x=3\ny=4\n_z=9\n__all__={sequence}"))
            .unwrap();
        let p = session.compile(app.clone()).unwrap();
        let a = analyze(&p, Policy::default()).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        let module = p.modules[&p.names.find("api").unwrap()];
        let keys = a
            .export_names(&p, module.file)
            .iter()
            .map(|&n| p.name(n))
            .collect::<Vec<_>>();
        assert_eq!(keys, want);
        let slot = Place::Global(p.function(Program::ENTRY).file, p.names.find("_z").unwrap());
        assert_eq!(a.memory.contains_key(&slot), want.contains(&"_z"));
    }
    let p = session.compile(source("import api\nprint(api.x)")).unwrap();
    assert!(p.star_sources.is_empty());
}

#[test]
fn exports_never_assume_a_stale_list_or_a_fallback_hook() {
    use imre_analysis::analyze;
    for (extra, change) in [
        ("", "api.__all__[0]='z'"),
        ("", "names=api.__all__\nnames.append('z')"),
        ("", "api.__all__=('z',)"),
        ("", "del api.__all__"),
        ("__all__.append('z')", ""),
        ("def __getattr__(key): return 31", ""),
    ] {
        let mut session = Session::new().unwrap();
        session
            .update("api.py", &format!("x=3\nz=7\n__all__=['x']\n{extra}"))
            .unwrap();
        let text = format!("import api\n{change}\nfrom api import *");
        let p = session.compile(source(&text)).unwrap();
        let a = analyze(&p, Policy::default()).unwrap();
        assert!(
            a.issues
                .iter()
                .any(|i| i.message.contains("wildcard import")),
            "{extra} {change} {:?}",
            a.issues
        );
        assert!(imre_layout::lower(&p, &a).is_err());
    }
}

#[test]
fn a_new_global_name_reaches_transitive_wildcards() {
    use imre_analysis::{Observation, Place, analyze};
    let mut session = Session::new().unwrap();
    session
        .update(
            "first.py",
            "def assign():\n global x\n x=71\nassign()\n_y=9",
        )
        .unwrap();
    session.update("api.py", "from first import *").unwrap();
    let p = session
        .compile(source("from api import *\nprint(x)"))
        .unwrap();
    let a = analyze(&p, Policy::default()).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    let slot = |file, name| Place::Global(file, p.names.find(name).unwrap());
    let file = p.function(Program::ENTRY).file;
    assert_eq!(a.slot(slot(file, "x")).exact_int(), Some(71));
    assert!(!a.memory.contains_key(&slot(file, "_y")));
    let mid = p.modules[&p.names.find("api").unwrap()];
    let frame = a.frame(Program::ENTRY);
    assert!(
        frame
            .effects
            .contains(&Observation::Read(slot(mid.file, "x")))
    );
    assert!(frame.may_write(slot(file, "x")));
}

#[test]
fn deferred_imports_skip_unread_bodies_and_track_scope_edits() {
    use imre_frontend::Discovery;
    let mut session = Session::new().unwrap();
    let root = "__main__.py";
    session
        .update("deferred.py", "this is invalid syntax!")
        .unwrap();
    for (source, called) in [
        ("def f(): import deferred\n", false),
        ("def f(): import deferred\nf()", true),
        ("def f(): import deferred\n", false),
    ] {
        session.update(root, source).unwrap();
        let p = session
            .discover_path("/src/__main__.py", Discovery::Demand(&Default::default()))
            .unwrap();
        assert_eq!(p.files.len(), 1);
        let n = p.names.find("deferred").unwrap();
        assert!(p.deferred.contains(&n));
        let a = imre_analysis::analyze(&p, Policy::default()).unwrap();
        assert_eq!(a.required_modules.contains(&n), called);
        assert_eq!(a.issues.is_empty(), !called);
    }
    session
        .update(root, "class Body:\n import deferred")
        .unwrap();
    let error = session
        .discover_path("/src/__main__.py", Discovery::Demand(&Default::default()))
        .unwrap_err();
    assert!(error.contains("deferred.py"), "{error}");
}

#[test]
fn eager_paths_override_deferred_ancestors_and_keep_real_children() {
    use imre_frontend::Discovery;
    let mut session = Session::new().unwrap();
    session.update("pkg/__init__.py", "flag=2").unwrap();
    session.update("pkg/sub.py", "value=4").unwrap();
    session.update("pkg/late.py", "value=9").unwrap();
    session.update("eager.py", "import pkg.sub").unwrap();
    session.update("__main__.py",
        "def load():\n import pkg\n from pkg import late, flag\n return late.value+flag\nimport eager\nprint(load())",
    ).unwrap();
    let p = session
        .discover_path("/src/__main__.py", Discovery::Demand(&Default::default()))
        .unwrap();
    let late = p.names.find("pkg.late").unwrap();
    assert_eq!(p.deferred.iter().copied().collect::<Vec<_>>(), [late]);
    let a = imre_analysis::analyze(&p, Policy::default()).unwrap();
    assert!(a.required_modules.contains(&late));
    let p = session.compile_path("/src/__main__.py").unwrap();
    assert!(p.deferred.is_empty());
    let a = imre_analysis::analyze(&p, Policy::default()).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
}

#[test]
fn compile_requires_supported_flags_on_every_edge() {
    for (middle, clear) in [(1024, true), (1025, false), (33792, false), (0, false)] {
        let p = checked(&format!(
            "def parse(n):\n if n == 0: flag=1024\n elif n == 1: flag={middle}\n else: flag=5120\n return compile('x','s','exec',flag)\nfor n in range(3): print(len(parse(n).body))"
        ));
        let a = imre_analysis::analyze(&p, Policy::default()).unwrap();
        assert_eq!(a.issues.is_empty(), clear, "flags {middle}: {:?}", a.issues);
        if clear {
            imre_layout::lower(&p, &a).unwrap();
        } else {
            assert!(
                a.issues
                    .iter()
                    .any(|i| i.message.contains("unoptimized AST"))
            );
        }
    }
}
