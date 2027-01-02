use imre_frontend::Session;
use imre_ir::{Func, Integers, Op, Policy, Source, VerifiedProgram};

const RECORD: &str = r#"
class Slot:
    def __init__(self,i): self.value = i
    def shift(self): self.value += 3
    def merge(self,x):
        self.value = self.value - x.value if self.value > 10 else self.value + x.value
        return self
def collect(seq):
    acc = seq[0]
    for x in seq[1:]:
        acc=acc.merge(x)
    return acc
def run(n):
    data = [None]*n
    for i in range(n):
        data[i] = Slot(i)
    for x in data:
        x.shift()
    return collect(data)
print(run(11).value)
"#;

fn verify(src: &str, count: usize) {
    let p = Session::new()
        .unwrap()
        .compile(Source {
            name: "local.py".into(),
            text: src.into(),
        })
        .unwrap();
    for integers in [Integers::Python, Integers::Wrap64] {
        let mut p = VerifiedProgram::new(p.clone()).unwrap();
        let (a, s) = imre_opt::optimize(&mut p, Policy { integers }).unwrap();
        imre_ir::verify(&p).unwrap();
        assert!(a.issues.is_empty(), "{:?}", a.issues);
        assert_eq!(s.streamed_collections, count, "{s:?}\n{src}");
        if count > 0 {
            let f = Func::at(
                p.functions
                    .iter()
                    .position(|f| p.name(f.name) == "run")
                    .unwrap(),
            );
            let body = &p.function(f).body;
            let frame = a.frame(f);
            assert!(
                !body
                    .blocks()
                    .filter(|&b| frame.live(b))
                    .flat_map(|b| body.ops(b))
                    .any(|&v| matches!(body.op(v), Op::SetIndex | Op::List | Op::ListBuilder))
            );
            let allocations = a
                .exposure
                .iter()
                .filter(|(site, _)| {
                    site.function == f
                        && matches!(a.value(**site).kind(), Some(imre_analysis::Kind::Record(_)))
                })
                .map(|(_, x)| x.frame_local())
                .collect::<Vec<_>>();
            assert_eq!(allocations, [false, true], "{allocations:?}");
        }
    }
}

#[test]
fn ordered_private_fields_can_use_a_single_scratch_row() {
    verify(RECORD, 1);
    verify(
        &RECORD
            .replace("data = [None]*n", "data = []")
            .replace("data[i] = Slot(i)", "data.append(Slot(i))"),
        1,
    );
    verify(
        &RECORD.replace(
            "data = [None]*n\n    for i in range(n):\n        data[i] = Slot(i)",
            "data = [Slot(i) for i in range(n)]",
        ),
        1,
    );
    verify(&RECORD.replace("    for x in data:\n        x.shift()\n","")
        .replace("return collect(data)","acc=data[0]\n    for other in data[1:]:\n        acc=acc.merge(other)\n    return acc"),1);
}

#[test]
fn aliases_observers_and_nonuniform_data_block_reordering() {
    for s in [
        RECORD.replace("return self", "return x"),
        RECORD.replace("self.value += 3", "print(self.value)"),
        RECORD.replace("self.value = i", "self.value = i; print(i)"),
        RECORD.replace("data[i]", "data[-i]"),
        RECORD.replace("[None]*n", "[None]*(n+1)"),
        RECORD.replace("seq[1:]", "seq[2:]"),
        RECORD.replace("x.shift()", "x.shift(); data[0].value = 10"),
        RECORD.replace(
            "return collect(data)",
            "data[1]=data[0]\n    return collect(data)",
        ),
        RECORD.replace("x.shift()", "x.shift(); print(x is data[0])"),
        RECORD.replace("x.shift()", "x.shift(); break"),
        RECORD
            .replace("self.value = i", "self.value=i; log.append(self)")
            .replace("class Slot:", "log=[]\nclass Slot:"),
    ] {
        verify(&s, 0);
    }
}

#[test]
fn only_one_phase_can_fail() {
    let div = RECORD.replace("self.value = i", "self.value = 5.0 / (i-7)");
    verify(&div, 1);
    verify(
        &div.replace("self.value += 3", "self.value /= (self.value+1.0)"),
        0,
    );
}
