use imre_analysis::{Kind, Place};
use imre_frontend::Session;
use imre_ir::{Body, Func, Integers, Op, Policy, Program, Source, verify};
use imre_opt::{Budget, specialize};
use std::sync::Arc;

fn program(text: &str) -> imre_ir::VerifiedProgram {
    imre_ir::VerifiedProgram::new(
        Session::new()
            .unwrap()
            .compile(Source {
                name: "contexts.py".into(),
                text: text.into(),
            })
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn the_first_solve_may_contain_false_cross_products() {
    let mut p = program(
        "def apply(fn,x):return fn(x)\ndef twice(x):return x+x\ndef last(x):return x[-1]\nprint(apply(twice,11),apply(last,'abc'),apply(twice,21))",
    );
    let broad = imre_analysis::analyze(&p, Policy::default()).unwrap();
    assert!(!broad.issues.is_empty());
    let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert_eq!(s.versions, 1);
    let (copy, original) = p.versions.iter().next().unwrap();
    assert!(Arc::ptr_eq(
        &p.function(copy).body,
        &p.function(original).body
    ));
    assert_eq!(a.frame(Func::new(2)).result.kind(), Some(Kind::Int));
    assert_eq!(a.frame(Func::new(3)).result.kind(), Some(Kind::Str));
    let calls = &a.frame(Program::ENTRY).calls;
    let targets: Vec<_> = calls.values().map(|row| row[0].callee).collect();
    assert_eq!(targets[0], targets[2]);
    assert_ne!(targets[0], targets[1]);
    verify(&p).unwrap();
}

#[test]
fn recursive_edges_stay_with_their_concrete_family() {
    let mut p = program(
        "def even(n,x):\n if n:return odd(n-1,x)\n return x\ndef odd(n,x):\n if n:return even(n-1,x)\n return x\nprint(even(7,4),even(5,'abc'))",
    );
    let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert_eq!(s.versions, 2);
    let families: Vec<_> = a.calls.order.iter().filter(|c| c.recursive).collect();
    assert_eq!(families.len(), 2);
    for family in families {
        let [f, g] = family.members.as_slice() else {
            panic!("incomplete recursive family")
        };
        assert!(a.frame(*f).result.kind().is_some());
        assert_eq!(a.frame(*f).result.kind(), a.frame(*g).result.kind());
    }
}

#[test]
fn default_storage_belongs_to_the_declaration() {
    let mut p = program("def f(x,y=[]):\n y.append(1)\n return x, len(y)\nprint(f(1),f('s'))");
    let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert_eq!(s.versions, 1);
    let declaration = p.versions.iter().next().unwrap().1;
    let defaults: Vec<_> = a
        .memory
        .keys()
        .filter_map(|k| match k {
            Place::Default(f, _) => Some(*f),
            _ => None,
        })
        .collect();
    assert_eq!(defaults, [declaration]);
}

#[test]
fn no_budget_preserves_the_residual_and_its_errors() {
    for budget in [
        Budget {
            extra_rows: 0,
            versions_per_source: 16,
            rounds: 4,
        },
        Budget {
            extra_rows: 1024,
            versions_per_source: 1,
            rounds: 4,
        },
        Budget {
            extra_rows: 1024,
            versions_per_source: 8,
            rounds: 0,
        },
    ] {
        let mut p = program("def add(x):return x+x\nprint(add(1), add('s'))");
        let (a, s) = specialize(&mut p, Policy::default(), Some(budget)).unwrap();
        assert!(!a.issues.is_empty());
        assert_eq!(s.versions, 0);
        assert_eq!(p.functions.len(), 2);
    }
}

#[test]
fn signed_word_eligibility_is_specific_to_one_policy() {
    for (integers, copies) in [(Integers::Python, 1), (Integers::Wrap64, 0)] {
        let mut p = program("def plus(x):return x+1\nprint(plus(5), plus(9223372036854775808))");
        let (a, s) = specialize(&mut p, Policy { integers }, None).unwrap();
        assert_eq!(s.versions, copies);
        let mut flags: Vec<_> = a
            .frame(Program::ENTRY)
            .calls
            .values()
            .map(|row| {
                let f = row[0].callee;
                a.frame(f)
                    .fact(p.function(f).body.params(Body::ENTRY)[0])
                    .interval
                    .word()
            })
            .collect();
        flags.sort_unstable();
        assert_eq!(flags, [integers == Integers::Wrap64, true]);
    }
}

#[test]
fn verify_rejects_implementations_on_non_calls() {
    let mut p = program("def f():return 1\nprint(f())");
    let version = p.fork_function(Func::new(1));
    let body = &p.function(Program::ENTRY).body;
    let value = body
        .values()
        .find(|&v| matches!(body.op(v), Op::Function(_)))
        .unwrap();
    assert!(p.redirect(Program::ENTRY, value, version).is_err());
    verify(&p).unwrap();
    let mut p = p.into_inner();
    p.versions.select(Program::ENTRY, value, version);
    assert!(verify(&p).err().unwrap().contains("specialized call edge"));
}

#[test]
fn forwarders_reuse_existing_implementations() {
    let mut p = program(
        "def select(flag):return 1 if flag else 'x'\ndef forward(flag):return select(flag)\nprint(select(True),select(False),forward(True),forward(False))",
    );
    let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert_eq!(s.versions, 3);
    assert_eq!(s.reused_calls, 2);
    let calls = &a.frame(Program::ENTRY).calls;
    let targets: Vec<_> = calls.values().map(|row| row[0].callee).collect();
    for (&direct, &wrapper) in targets[..2].iter().zip(&targets[2..]) {
        assert_eq!(
            direct,
            a.frame(wrapper).calls.values().next().unwrap()[0].callee
        );
    }
    assert!(!a.frame(Func::new(1)).reachable());
}

#[test]
fn budget_charges_the_entire_recursive_family_atomically() {
    let mut p = program(
        "def left(x,n):return right(x,n-1) if n else x\ndef right(x,n):return left(x,n-1) if n else x\nprint(left(2,2),left('a',1))",
    );
    let weight = p.functions[1..]
        .iter()
        .map(|f| f.body.values().len() + f.body.edges().len() + f.body.blocks().len())
        .sum::<usize>();
    let mut exact = p.clone();
    let (_, s) = specialize(
        &mut p,
        Policy::default(),
        Some(Budget {
            extra_rows: weight - 1,
            versions_per_source: 2,
            rounds: 3,
        }),
    )
    .unwrap();
    assert_eq!(s.versions, 0);
    assert_eq!(s.deferred_groups, 1);
    let (_, s) = specialize(
        &mut exact,
        Policy::default(),
        Some(Budget {
            extra_rows: weight,
            versions_per_source: 2,
            rounds: 3,
        }),
    )
    .unwrap();
    assert_eq!(s.versions, 2);
    assert_eq!(s.extra_rows, weight);
}

#[test]
fn inactive_bodies_do_not_reserve_dense_fact_tables() {
    let mut p = program(
        "def unused(a):\n for x in a: print(x)\ndef identity(x):return x\nprint(identity(17))",
    );
    let (a, _) = specialize(&mut p, Policy::default(), None).unwrap();
    let inactive = a.frame(Func::new(1));
    assert!(!inactive.reachable());
    assert!(inactive.values.is_empty() && inactive.blocks.is_empty() && inactive.edges.is_empty());
    let live = a.frame(Func::new(2));
    assert_eq!(
        live.values.len(),
        p.function(Func::new(2)).body.values().len()
    );
    assert_eq!(live.result.interval.single(), Some(17));
}

#[test]
fn a_failed_edit_preserves_the_previous_revision_and_its_routes() {
    let mut p = program("def f(x):return x\ndef constant():return 0\nprint(f(1),f('s'))");
    specialize(&mut p, Policy::default(), None).unwrap();
    let previous = p.function(Program::ENTRY).body.clone();
    let replacement = (*p.function(Func::new(2)).body).clone();
    let incompatible = (*p.function(Func::new(1)).body).clone();
    assert!(p.replace_body(Program::ENTRY, incompatible).is_err());
    assert!(
        p.replace_body(Program::ENTRY, replacement)
            .unwrap_err()
            .contains("specialized call edge")
    );
    assert!(Arc::ptr_eq(&previous, &p.function(Program::ENTRY).body));
    verify(&p).unwrap();
    assert!(
        imre_analysis::analyze_verified(&p, Policy::default())
            .unwrap()
            .issues
            .is_empty()
    );
}

#[test]
fn guard_a_trip_count_without_asserting_the_hot_domain() {
    for (operation, limit) in [("math.factorial(n)", 20), ("2**n", 62), ("3<<n", 61)] {
        let src =
            format!("import math,sys\nn=int(sys.argv[1])\nfor i in range({operation}):\n print(i)");
        let mut p = program(&src);
        let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        assert_eq!(s.guarded_regions, 1, "{operation}");
        let b = &p.function(Program::ENTRY).body;
        let f = a.frame(Program::ENTRY);
        let guard = b
            .values()
            .find(|&v| b.op(v) == Op::FitsIndex(limit))
            .unwrap();
        assert!(!f.fact(b.args(guard)[0]).interval.word());
        let imre_ir::Term::Branch { condition, yes, no } = b.term(Body::ENTRY) else {
            panic!()
        };
        assert_eq!(condition, guard);
        assert!(f.taken(no) && f.taken(yes));
        let x = b.params(b.target(yes))[0];
        assert_eq!(
            f.fact(x).interval,
            imre_analysis::Interval::new(0, limit.into())
        );
        verify(&p).unwrap();
        let mut p = program(&src);
        let (_, s) = specialize(
            &mut p,
            Policy {
                integers: Integers::Wrap64,
            },
            None,
        )
        .unwrap();
        assert_eq!(s.guarded_regions, 0);
        let mut p = program(&src);
        let (_, s) = specialize(
            &mut p,
            Policy::default(),
            Some(Budget {
                versions_per_source: 2,
                extra_rows: 1,
                rounds: 3,
            }),
        )
        .unwrap();
        assert_eq!(s.guarded_regions, 0);
    }
}

#[test]
fn every_live_initializer_must_guarantee_a_field() {
    let mut p = program(
        "class Node:\n def __init__(self,child=None):\n  self.child=child\n  if child is not None:self.extra=child\ndef other():yield 1\na=Node()\nb=Node(a)\nprint(next(other()))",
    );
    let (a, _) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert!(
        p.versions
            .iter()
            .any(|(_, f)| p.name(p.function(f).name) == "Node.__init__")
    );
    let field = |name| Place::Field(imre_ir::Class::at(0), p.names.find(name).unwrap());
    assert!(a.initialized.contains(&field("child")));
    assert!(!a.initialized.contains(&field("extra")));
}

#[test]
fn publishing_an_unstarted_generator_does_not_initialize_fields() {
    let mut p = program(
        "def helper(s):\n s.value=2\n yield 3\nclass A:\n def __init__(self):\n  self.safe=1\n  self.g=helper(self)\na=A()\nnext(a.g)",
    );
    let (a, _) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    let field = |name| Place::Field(imre_ir::Class::at(0), p.names.find(name).unwrap());
    assert!(a.initialized.contains(&field("safe")));
    assert!(!a.initialized.contains(&field("value")));
}

#[test]
fn deferred_body_reads_matter_at_the_first_possible_execution() {
    for constructor in ["yielding()", "map(callback,[1])"] {
        for (order, ready) in [("next(it)\nlate=7", false), ("late=7\nnext(it)", true)] {
            let mut p = program(&format!(
                "def callback(x):return late\ndef yielding():yield late\nit={constructor}\n{order}"
            ));
            let (a, _) = specialize(&mut p, Policy::default(), None).unwrap();
            assert!(a.issues.is_empty(), "{:?}", a.issues);
            let slot = Place::Global(
                p.function(Program::ENTRY).file,
                p.names.find("late").unwrap(),
            );
            assert_eq!(
                a.initialized.contains(&slot),
                ready,
                "{constructor} {order}"
            );
        }
    }
}

#[test]
fn projected_results_keep_the_call_and_the_original_ssa_input() {
    let text = "def decorate(flag, x):\n if flag:\n  print(1)\n  return x\n else:\n  a=x\n  return a\nprint(decorate(True,3),decorate(False,'ok'),decorate(False,42))";
    let p = program(text);
    let a = imre_analysis::analyze_verified(&p, Policy::default()).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    let frame = a.frame(Program::ENTRY);
    let callee = Func::new(1);
    assert!(
        a.frame(callee)
            .effects
            .contains(&imre_analysis::Observation::External)
    );
    let mut count = 0;
    for (&v, calls) in &frame.calls {
        for call in calls.iter().filter(|c| c.callee == callee) {
            let source = a
                .frame(callee)
                .returned_value(call)
                .expect("same parameter on both exits");
            assert_eq!(frame.fact(v), frame.fact(source));
            count += 1;
        }
    }
    assert_eq!(count, 3);
}

#[test]
fn ambiguous_returns_and_generators_do_not_project_an_argument() {
    for code in [
        "if flag:\n  x=2\n return x",
        "if flag:\n  return 2\n return x",
        "yield x\n return x",
        "while flag:\n  x=5\n  flag=False\n return x",
        "return x+0",
    ] {
        let p = program(&format!("def change(flag,x):\n {code}\nchange(False,7)"));
        let a = imre_analysis::analyze_verified(&p, Policy::default()).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        let call = a
            .frame(Program::ENTRY)
            .calls
            .values()
            .flatten()
            .next()
            .unwrap();
        assert!(
            a.frame(call.callee).returned_value(call).is_none(),
            "{code}"
        );
    }
}

#[test]
fn widened_transparent_parameter_needs_neither_a_union_nor_a_new_version() {
    let mut text = String::from("def keep(value):\n print(1)\n return value\n");
    for i in 0..35 {
        text.push_str(&format!("@keep\ndef f{i}():return {i}\n"));
    }
    text.push_str("print(f24(),f34())");
    let mut p = program(&text);
    let (a, stats) = specialize(&mut p, Policy::default(), None).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert_eq!(stats.versions, 0);
    let f = Func::new(1);
    let arg = p.function(f).body.params(imre_ir::Body::ENTRY)[0];
    let frame = a.frame(f);
    assert_eq!(frame.erased_return(), Some(arg));
    assert!(
        frame
            .effects
            .contains(&imre_analysis::Observation::External)
    );
}

fn many_items(declaration: &str, protect: bool) -> imre_ir::VerifiedProgram {
    use std::fmt::Write;
    let mut text = String::from(declaration);
    for i in 0..31 {
        writeln!(text, "def item{i}(): return {i}").unwrap();
    }
    if protect {
        text.push_str("try:\n");
    }
    for i in 0..31 {
        writeln!(text, "{}apply(item{i})", if protect { "    " } else { "" }).unwrap();
    }
    if protect {
        text.push_str("except AttributeError: pass\n");
    }
    program(&text)
}

fn rows(p: &Program) -> usize {
    p.functions
        .iter()
        .map(|f| {
            let b = &f.body;
            b.values().len() + b.edges().len() + b.blocks().len()
        })
        .sum()
}

#[test]
fn widened_formals_are_replaced_with_actual_arguments_at_cost() {
    for protect in [true, false] {
        let mut p = many_items(
            "def apply(f):\n f.tag=True\n f.alias=f.tag\n return f\n",
            protect,
        );
        let initial = rows(&p);
        let (a, s) = specialize(&mut p, Policy::default(), None).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        assert_eq!(s.integrated_calls, 31);
        assert_eq!(s.versions, 0);
        assert_eq!(s.extra_rows, rows(&p) - initial);
        assert!(!a.frame(Func::new(1)).reachable());
        for field in ["tag", "alias"] {
            let key = p.names.find(field).unwrap();
            for item in 2..33 {
                let slot = Place::FunctionField(Func::new(item), key);
                assert_eq!(a.slot(slot).kind(), Some(Kind::Bool));
                assert!(a.frame(Program::ENTRY).may_write(slot));
            }
        }
        verify(&p).unwrap();
    }
}

#[test]
fn integration_respects_growth_and_round_limits() {
    for (rounds, limit, expected) in [(0, 1024, 0), (3, 0, 0), (3, 9, 0), (3, 20, 1)] {
        let mut p = many_items("def apply(f):\n f.tag=True\n return f\n", true);
        let initial = rows(&p);
        let (a, s) = specialize(
            &mut p,
            Policy::default(),
            Some(Budget {
                extra_rows: limit,
                versions_per_source: 1,
                rounds,
            }),
        )
        .unwrap();
        assert!(a.frame(Func::new(1)).reachable());
        assert_eq!(s.integrated_calls, expected);
        assert_eq!(s.extra_rows, rows(&p) - initial);
        assert!(s.extra_rows <= limit);
        verify(&p).unwrap();
    }
}

#[test]
fn integration_excludes_environment_state_and_nonlinear_control_flow() {
    for declaration in [
        "def apply(f,n=5):\n f.tag=n\n return f\n",
        "def make(n):\n def inner(f):\n  f.tag=n\n  return f\n return inner\napply=make(5)\n",
        "def apply(f):\n if f: f.tag=True\n return f\n",
        "def apply(f):\n yield f\n",
    ] {
        let mut p = many_items(declaration, false);
        let (_, s) = specialize(&mut p, Policy::default(), None).unwrap();
        assert_eq!(s.integrated_calls, 0, "{declaration}");
        verify(&p).unwrap();
    }
}

#[test]
fn failing_conversion_cuts_only_the_continuation_and_preserves_versions() {
    let mut p = program(
        "def identity(x):return x\ntry:\n print('%s' % ())\n identity(False)\nexcept TypeError:\n print(identity(7))",
    );
    let entry = Program::ENTRY;
    let definition = Func::new(1);
    let version = p.fork_function(definition);
    let body = &p.function(entry).body;
    let calls: Vec<_> = body
        .values()
        .filter(|&v| {
            body.op(v) == Op::Call
                && body
                    .args(v)
                    .get(1)
                    .is_some_and(|&x| matches!(body.op(x), Op::Bool(_) | Op::Int(_)))
        })
        .collect();
    assert_eq!(calls.len(), 2);
    for site in calls {
        p.redirect(entry, site, version).unwrap();
    }
    // Isolate renumbering of an existing route. The normal specializer
    // can legitimately choose a new version for the integer call.
    let pinned = Budget {
        versions_per_source: 2,
        extra_rows: 0,
        rounds: 0,
    };
    let (a, s) = specialize(&mut p, Policy::default(), Some(pinned)).unwrap();
    verify(&p).unwrap();
    assert_eq!(s.expanded_formats, 1);
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    assert!(a.frame(version).reachable());
    assert!(!a.frame(definition).reachable());
    let body = &p.function(entry).body;
    assert!(!body.values().any(|v| body.op(v) == Op::Bool(false)));
    let calls: Vec<_> = body
        .values()
        .filter(|&v| p.versions.resolve(entry, v, definition) == version)
        .collect();
    assert_eq!(calls.len(), 1);
    assert!(matches!(body.op(body.args(calls[0])[1]), Op::Int(_)));
}
