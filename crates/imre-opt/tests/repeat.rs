use imre_frontend::Session;
use imre_ir::{Policy, Source, VerifiedProgram};

fn run(src: &str) -> imre_opt::Statistics {
    let p = Session::new()
        .unwrap()
        .compile(Source {
            name: "repeated.py".into(),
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
fn reuse_only_private_computations() {
    for (helper, expected) in [
        ("return sum([k*k for k in x])", 1),
        ("return 100//len(x)", 1),
        ("t=0\n for i,v in enumerate(x): t+=i*v\n return t", 1),
        ("x[0]+=1\n return x[0]", 0),
        ("x.append(4)\n return len(x)", 0),
        ("print(x[0])\n return x[0]", 0),
        ("return hash(x[0])", 0),
        ("return id(x)", 0),
        ("return visit(x)", 0),
        ("return next(shared,0)", 0),
        ("return cycle(x,1)", 0),
    ] {
        let code = format!(
            "def cycle(x,n):\n if n:return cycle(x,n-1)\n return x[0]\ndef visit(x):\n x[0]=6\n return 7\nshared=iter([1,2])\ndef term(x):\n {helper}\ndef repeat(n):\n a=[1,2]\n total=1\n for _ in range(n):\n  total+=term(a)\n return total\nprint(repeat(7))"
        );
        assert_eq!(run(&code).repeated_regions, expected, "{helper}");
    }
}

#[test]
fn isolate_accumulator_and_iteration_inputs() {
    for (body, expected) in [
        ("total+=term(1)", 1),
        ("total=total-term(4)", 1),
        ("total+=term(i)", 0),
        ("total+=term(total)", 0),
        ("total=term(1)+total", 0),
        ("if total: break\n  total+=term(1)", 0),
        ("if total: return 0\n  total+=term(3)", 0),
        ("v=term(1)\n  if total>1:v+=1\n  total+=v", 0),
        ("v=term(1)\n  for y in cursor:v+=y\n  total+=v", 0),
        ("v=term(1)\n  for y in [2,3]:v+=y\n  total+=v", 1),
        ("v=term(1)\n  for y in [2,3]:total+=y\n  total+=v", 0),
        ("total+=term(1)\n  print(total)", 0),
    ] {
        let code = format!(
            "def term(x):return x+1\ndef repeat(n):\n total=0\n cursor=iter([1,2])\n for i in range(n):\n  {body}\n return total\nprint(repeat(7))"
        );
        assert_eq!(run(&code).repeated_regions, expected, "{body}");
    }
}

#[test]
fn independent_components_preserve_their_own_seeds() {
    assert_eq!(run("def term():return 7\ndef f(n):\n a=1\n for i in range(n): a+=term()\n b=a\n for j in range(n): b-=term()\n return b\nprint(f(77))").repeated_regions,2);
}
