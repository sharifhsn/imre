use imre_frontend::Session;
use imre_ir::{Integers, Policy, Source, verify};

fn shortcuts(src: &str, mode: Integers) -> usize {
    let program = Session::new()
        .unwrap()
        .compile(Source {
            name: "sum.py".into(),
            text: src.into(),
        })
        .unwrap();
    let mut program = imre_ir::VerifiedProgram::new(program).unwrap();
    let (a, report) = imre_opt::optimize(&mut program, Policy { integers: mode }).unwrap();
    verify(&program).unwrap();
    assert!(a.issues.is_empty(), "{:?}", a.issues);
    report.shortened_reductions
}

fn count(body: &str, result: &str, mode: Integers) -> usize {
    let src = format!(
        "def f(n):\n total=0\n for i in range(1,n):\n  {body}\n return {result}\nprint(f(7))\n"
    );
    shortcuts(&src, mode)
}

#[test]
fn monotonicity_and_zero_demand_do_not_depend_on_surface_syntax() {
    for mode in [Integers::Python, Integers::Wrap64] {
        for body in [
            "if n%i == 0: total+=1",
            "if i<4: total=1+total\n  else: total=total+0",
            "if i>2:\n   total -= 1\n   continue\n  if i%2: total -= 1",
        ] {
            for result in ["total==0", "0 != total", "not total", "not (0 == total)"] {
                assert_eq!(count(body, result, mode), 1, "{body} -> {result}");
            }
        }
    }
}

#[test]
fn later_observations_prevent_a_shortcut() {
    for body in [
        "total+=1\n  print(i)",
        "total+=1\n  tmp = 1//(i-5)",
        "total+=1\n  if i==4: break",
        "if i % 2: total+=1\n  else: total-=1",
        "if total>1: total=0\n  else: total+=1",
        "total+=1\n  for j in range(i): total+=1",
    ] {
        assert_eq!(count(body, "total==0", Integers::Python), 0, "{body}");
    }
    for result in ["total", "total==1", "i==3", "total+1==0"] {
        assert_eq!(
            count("if i % 2: total+=1", result, Integers::Python),
            0,
            "{result}"
        );
    }
}

#[test]
fn a_word_sum_that_can_make_a_full_turn_is_not_monotone() {
    let body = "if i>1: total+=4611686018427387904";
    assert_eq!(count(body, "total==0", Integers::Python), 1);
    assert_eq!(count(body, "total==0", Integers::Wrap64), 0);
}

#[test]
fn cursor_observation_and_mutable_sources_prevent_a_shortcut() {
    let source = "def f(items):\n total=0\n for i in items:\n  if i>2: total+=1\n return total==0\nprint(f([1,2,3]))";
    assert_eq!(shortcuts(source, Integers::Python), 0);
    let source = "def f(n):\n total=0\n for i in range(n):\n  total+=1\n print(total)\n return total==0\nprint(f(5))";
    assert_eq!(shortcuts(source, Integers::Wrap64), 0);
}
