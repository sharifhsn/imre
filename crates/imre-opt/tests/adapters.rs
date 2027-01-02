use imre_analysis::{Adapter, Analysis, Kind, Observation, Place};
use imre_frontend::Session;
use imre_ir::{Func, Op, Policy, Program, Source, VerifiedProgram};

fn run(text: &str) -> (VerifiedProgram, Analysis, imre_opt::Statistics) {
    let original = Session::new()
        .unwrap()
        .compile(Source {
            name: "maps.py".into(),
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
fn callback_effect_belongs_to_the_consumer() {
    let (p, a, s) = run(
        "def f(x, n=1):\n global saved\n saved=x\n return x+n\ndef construct():return map(f,range(3))\ndef consume(it):return sum(it)\nprint(consume(construct()))",
    );
    assert_eq!(s.expanded_adapters, 1);
    assert_eq!(s.expanded_folds, 1);
    let effect = Observation::Write(Place::Global(
        p.function(Program::ENTRY).file,
        p.names.find("saved").unwrap(),
    ));
    let frame = |name: &str| {
        a.frame(Func::at(
            p.functions
                .iter()
                .position(|f| p.name(f.name) == name)
                .unwrap(),
        ))
    };
    assert!(!frame("construct").effects.contains(&effect));
    assert!(frame("consume").effects.contains(&effect));
    let (&site, &apply) = a
        .adapters
        .iter()
        .find_map(|(s, kind)| {
            if let Adapter::Map(f) = kind {
                Some((s, f))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(
        p.function(site.function).body.op(site.value),
        Op::Map(apply)
    );
    assert!(
        frame("consume")
            .resumes
            .values()
            .any(|targets| targets.contains(&apply))
    );
    assert_eq!(a.frame(apply).result.kind(), Some(Kind::Int));
    assert_eq!(a.slot(Place::Element(site)).kind(), Some(Kind::Int));
}

#[test]
fn no_row_means_no_callback_or_side_effect() {
    let (_, a, s) = run("def f(x):return unresolved(x)\nit=map(f,[4])\nprint(next(map(f,[]),1))");
    assert_eq!(s.expanded_adapters, 2);
    for kind in a.adapters.values() {
        if let Adapter::Map(f) = kind {
            assert!(!a.frame(*f).reachable());
        }
    }
    assert!(!a.frame(Func::at(1)).reachable());
}

#[test]
fn bind_only_valid_calls_and_preserve_rebinding() {
    let (_, _, s) = run(
        "factory=map\ndef map(f,xs):return xs\nprint(list(factory(abs,[1])),map(abs,[2]))\ntry:factory(abs)\nexcept TypeError:pass",
    );
    assert_eq!(s.expanded_adapters, 1);
}

#[test]
fn reject_forged_application_frame() {
    let (p, a, _) = run("print(list(map(abs,[-3])))");
    let mut raw = p.into_inner();
    let apply = a
        .adapters
        .values()
        .find_map(|kind| match kind {
            Adapter::Map(f) => Some(*f),
            _ => None,
        })
        .unwrap();
    raw.functions[apply.index()].params.last_mut().unwrap().mode = imre_ir::ParamMode::KeywordOnly;
    assert!(
        imre_ir::verify(&raw)
            .unwrap_err()
            .contains("map application")
    );
}

#[test]
fn ordinary_calls_propagate_exhaustion_only_when_possible() {
    for (expr, can_stop) in [
        ("x+1", false),
        ("next(it,0)", false),
        ("next(it)", true),
        ("it.__next__()", true),
    ] {
        let (_, a, _) = run(&format!(
            "it=iter([1])\ndef f(x):return {expr}\nprint(list(map(f,[1,2])))"
        ));
        let apply = a
            .adapters
            .values()
            .find_map(|kind| match kind {
                Adapter::Map(f) => Some(*f),
                _ => None,
            })
            .unwrap();
        assert_eq!(a.frame(apply).can_raise_stop(), can_stop, "{expr}");
    }
}

#[test]
fn paths_to_a_shared_cursor_remember_if_exhaustion_is_swallowed() {
    for (expr, exposed) in [
        ("next(map(f,it))", true),
        ("next(map(f,it,strict=True))", false),
        ("next(map(f,it),0)", false),
        ("next(zip(map(f,it,strict=True),map(f,it)))", true),
        ("next(zip(map(f,it),map(f,it,strict=True)))", true),
    ] {
        let (_, a, _) = run(&format!(
            "def gen():\n yield 1\n return 77\ndef f(x):return x\nit=gen()\n{expr}"
        ));
        assert_eq!(
            a.raised_completions.contains(&Func::new(1)),
            exposed,
            "{expr}"
        );
        assert!(!a.memory.contains_key(&Place::StopValue), "{expr}");
    }
}

#[test]
fn the_callback_and_its_strict_inputs_have_separate_completion_paths() {
    let (_, a, _) = run(
        "def child():\n yield 1\n return 'ignored'\ndef stop(x):raise StopIteration(x)\ndef f(x):return stop(x)\ndef drive():\n z=yield from map(f,child(),strict=True)\n print(z)\nlist(drive())",
    );
    let completed = a
        .memory
        .iter()
        .find_map(|(slot, fact)| matches!(slot, Place::Completed(_)).then_some(fact))
        .unwrap();
    assert!(completed.has(Kind::None) && completed.has(Kind::Int));
    assert!(!completed.has(Kind::Str));
    assert!(a.raised_completions.is_empty());
}

#[test]
fn a_delegated_expression_does_not_require_an_exception_for_a_normal_return() {
    for (drive, demand) in [("yield from it", false), ("print((yield from it))", true)] {
        let (_, a, _) = run(&format!(
            "def child():\n yield 5\n return 3\ndef f(x):return x\ndef outer():\n it=map(f,child())\n {drive}\nlist(outer())",
        ));
        assert!(!a.memory.contains_key(&Place::StopValue));
        assert_eq!(
            a.memory.keys().any(|k| matches!(k, Place::Completed(_))),
            demand
        );
        assert!(a.raised_completions.is_empty());
    }
}

#[test]
fn pull_only_an_immediately_consumed_private_sequence() {
    let (p, a, stats) = run(r#"
def test(s):
    for x in s.split(maxsplit=1):
        print(x)
    for y in s.splitlines():
        break
    parts=s.split()
    for i in range(2):
        for x in parts:
            print(x)
        parts.append("end")
test("a b c")
"#);
    let pulled = a
        .adapters
        .iter()
        .filter(|(_, ad)| matches!(ad, Adapter::Parts(_)))
        .collect::<Vec<_>>();
    assert_eq!(pulled.len(), 2);
    assert_eq!(stats.streamed_collections, 2);
    for (site, _) in pulled {
        let code = &p.function(site.function).body;
        let graph = imre_ir::verify_body(code).unwrap();
        assert!(matches!(code.op(site.value), Op::Pull(_)));
        assert_eq!(code.op(graph.sole_user(site.value).unwrap()), Op::Iter);
        assert_eq!(a.value(*site).kind(), Some(Kind::Iterator));
    }
}
