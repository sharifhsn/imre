//! Cache immutable tuple projections across repeated numeric sweeps. The
//! table stores addresses of mutable lists, never snapshots of their data.
//! Shape checks finish before the first write. Once execution starts an
//! exception must escape with exactly the updates already performed.
use super::{
    Binary, Builtin, CmpOp, Completion, Emitter, Expr, ExprKind, Function, Module, Statement, Type,
    UnaryOp, body::FunctionBody, ir, none,
};
use plan::{Number, Op, Plan, Scan};

mod plan;

const ROWS: usize = 32;
const WINDOWS: usize = 96;

fn literal(x: f64) -> String {
    format!("0x{:016X}", x.to_bits())
}

fn require(ir: &mut FunctionBody, check: String, failed: &str) {
    let ok = ir.instruction(check);
    let next = ir.label();
    ir.conditional(&ok, &next, failed, Some(true));
    ir.start(&next);
}

fn poll(ir: &mut FunctionBody) {
    let signal = ir.instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
    let pending = ir.instruction(format!("icmp ne i8 {signal}, 0"));
    let slow = ir.label();
    let next = ir.label();
    ir.conditional(&pending, &slow, &next, Some(false));
    ir.start(&slow);
    let raised = ir.instruction("call i1 @imre_typed_interrupt()");
    ir.branch(&raised, "error", &next);
    ir.start(&next);
}

fn counted(ir: &mut FunctionBody, end: &str, body: impl FnOnce(&mut FunctionBody, &str)) {
    let slot = ir.name("%index");
    ir.entry_slot(&slot, "i64", None);
    let [test, row, finish] = std::array::from_fn(|_| ir.label());
    ir.line(format!("store i64 0, ptr {slot}"));
    ir.jump(&test);
    ir.start(&test);
    let i = ir.instruction(format!("load i64, ptr {slot}"));
    let more = ir.instruction(format!("icmp ult i64 {i}, {end}"));
    ir.branch(&more, &row, &finish);
    ir.start(&row);
    body(ir, &i);
    let next = ir.instruction(format!("add nuw i64 {i}, 1"));
    ir.line(format!("store i64 {next}, ptr {slot}"));
    ir.jump(&test);
    ir.start(&finish);
}

struct Table {
    storage: String,
    length: String,
    width: usize,
}

fn address(ir: &mut FunctionBody, base: &str, index: impl std::fmt::Display) -> String {
    ir.instruction(format!(
        "getelementptr inbounds i64, ptr {base}, i64 {index}"
    ))
}

impl Table {
    fn row(&self, ir: &mut FunctionBody, i: &str) -> String {
        ir.instruction(format!(
            "getelementptr inbounds [{} x i64], ptr {}, i64 {i}",
            self.width, self.storage
        ))
    }

    fn prepare(ir: &mut FunctionBody, scan: &Scan) -> Self {
        let src = scan.source;
        let tagged = ir.instruction(format!("call i64 @imre_seq_len(ptr %a{src})"));
        let length = ir.instruction(format!("lshr i64 {tagged}, 1"));
        require(ir, format!("icmp ule i64 {length}, {ROWS}"), "retry");
        let records = ir.instruction(format!("call ptr @imre_seq_data_readonly(ptr %a{src})"));
        let table = Self {
            storage: ir.name("%cols"),
            length,
            width: scan.columns.len(),
        };
        ir.entry_slot(
            &table.storage,
            format!("[{} x i64]", ROWS * table.width),
            None,
        );
        counted(ir, &table.length, |ir, i| {
            let input = address(ir, &records, i);
            let root = ir.instruction(format!("load ptr, ptr {input}"));
            let row = table.row(ir, i);
            for (index, column) in scan.columns.iter().enumerate() {
                let slot = address(ir, &row, index);
                let (last, parents) = column.path.split_last().unwrap();
                let mut parent = root.clone();
                for field in parents {
                    let p = address(ir, &parent, field);
                    parent = ir.instruction(format!("load ptr, ptr {p}"));
                }
                let field = address(ir, &parent, last);
                if let Some((len, exact)) = column.size {
                    let owner = ir.instruction(format!("load ptr, ptr {field}"));
                    let data = ir.instruction(format!(
                        "call ptr @imre_float_window(ptr {owner}, ptr %views, ptr %used, i64 {WINDOWS}, i64 {len}, i1 {exact})"
                    ));
                    require(ir, format!("icmp ne ptr {data}, null"), "retry");
                    ir.line(format!("store ptr {data}, ptr {slot}"));
                } else {
                    let x = ir.instruction(format!("load double, ptr {field}"));
                    ir.line(format!("store double {x}, ptr {slot}"));
                }
            }
        });
        table
    }

    fn sweep(&self, ir: &mut FunctionBody, scan: &Scan) {
        counted(ir, &self.length, |ir, i| {
            poll(ir);
            let row = self.row(ir, i);
            let fields: Vec<_> = scan
                .columns
                .iter()
                .enumerate()
                .map(|(n, column)| {
                    let p = address(ir, &row, n);
                    let ty = if column.size.is_some() {
                        "ptr"
                    } else {
                        "double"
                    };
                    ir.instruction(format!("load {ty}, ptr {p}"))
                })
                .collect();
            let mut results: Vec<String> = Vec::new();
            for op in &scan.ops {
                let number = |n: Number| match n {
                    Number::Literal(x) => literal(x),
                    Number::Argument(i) => format!("%a{i}"),
                    Number::Computed(i) => results[i].clone(),
                    Number::Field(i) => fields[i].clone(),
                };
                let result = match *op {
                    Op::Arithmetic(op, a, b) => {
                        ir.instruction(format!("{op} double {}, {}", number(a), number(b)))
                    }
                    Op::Load(column, at) => {
                        let p = address(ir, &fields[column], at);
                        ir.instruction(format!("load double, ptr {p}"))
                    }
                    Op::Update(column, at, op, rhs) => {
                        let p = address(ir, &fields[column], at);
                        let x = ir.instruction(format!("load double, ptr {p}"));
                        let y = ir.instruction(format!("{op} double {x}, {}", number(rhs)));
                        ir.line(format!("store double {y}, ptr {p}"));
                        y
                    }
                    Op::Power(base, exponent) => power(ir, &number(base), exponent),
                };
                results.push(result);
            }
        });
    }
}

/// Keep the same libm power operation as the runtime. A nonfinite
/// result includes both valid infinities and Python errors. Only the
/// latter may leave the loop. Do not substitute a reciprocal square root.
fn power(ir: &mut FunctionBody, base: &str, exponent: f64) -> String {
    let args = format!("double {base}, double {}", literal(exponent));
    let x = ir.instruction(format!("call double @pow({args}) nobuiltin nounwind"));
    let bits = ir.instruction(format!("bitcast double {x} to i64"));
    let magnitude = ir.instruction(format!("and i64 {bits}, 9223372036854775807"));
    let normal = ir.instruction(format!("icmp ult i64 {magnitude}, 9218868437227405312"));
    let [cold, merge] = std::array::from_fn(|_| ir.label());
    let hot = ir.current.clone();
    ir.conditional(&normal, &merge, &cold, Some(true));
    ir.start(&cold);
    let checked = ir.instruction(format!("call double @imre_nonnegative_pow({args})"));
    let error = ir.instruction("call i32 @imre_error_pending()");
    let ok = ir.instruction(format!("icmp eq i32 {error}, 0"));
    ir.branch(&ok, &merge, "error");
    ir.start(&merge);
    ir.instruction(format!("phi double [{x}, %{hot}], [{checked}, %{cold}]"))
}

impl Plan {
    fn worker(&self) -> FunctionBody {
        let mut ir = FunctionBody::new("entry", "error");
        ir.entry_slot("%views", format!("[{WINDOWS} x {{ ptr, ptr, i64 }}]"), None);
        ir.entry_slot("%used", "i64", Some("0"));
        let tables: Vec<_> = self
            .scans
            .iter()
            .map(|s| Table::prepare(&mut ir, s))
            .collect();
        counted(&mut ir, "%count", |ir, _| {
            poll(ir);
            for (scan, table) in self.scans.iter().zip(&tables) {
                table.sweep(ir, scan);
            }
        });
        ir.end("ret i8 1");
        ir.start("retry");
        ir.end("ret i8 0");
        ir.start("error");
        ir.end("ret i8 2");
        ir
    }
}

impl Emitter<'_, '_> {
    pub(super) fn float_row_sweeps(&mut self, f: &Function) {
        if self.plain_native
            || self.uses_threads
            || !self.module.source_frames.is_empty()
            || !self.unobserved_identity
        {
            return;
        }
        let Some(plan) = Plan::analyze(self.module, f) else {
            return;
        };
        let count = self.borrow_slot(plan.count).operand;
        let tag = self.instruction(format!("trunc i64 {count} to i1"));
        let n = self.instruction(format!("ashr i64 {count}, 1"));
        let enough = self.instruction(format!("icmp sge i64 {n}, 4"));
        let ready = self.instruction(format!("and i1 {tag}, {enough}"));
        let [prepare, finish, fallback] = std::array::from_fn(|_| self.label());
        self.branch(&ready, &prepare, &fallback);
        self.start(&prepare);
        let mut signature = vec!["i64 %count".to_string()];
        let mut operands = vec![format!("i64 {n}")];
        for &i in &f.params {
            if f.locals[i] == Type::Float || plan.scans.iter().any(|s| s.source == i) {
                let ty = f.locals[i].llvm();
                signature.push(format!("{ty} %a{i}"));
                operands.push(format!("{ty} {}", self.borrow_slot(i).operand));
            }
        }
        let name = self.output.reduction_worker(
            plan.worker(),
            "float_row_sweep",
            "i8",
            &signature.join(", "),
        );
        let status = self.instruction(format!("call i8 @{name}({})", operands.join(", ")));
        let failed = self.instruction(format!("icmp eq i8 {status}, 2"));
        self.check_failed(&failed);
        let complete = self.instruction(format!("icmp eq i8 {status}, 1"));
        self.branch(&complete, &finish, &fallback);
        self.start(&finish);
        self.route(Completion::Return(none()));
        self.start(&fallback);
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn require_stable_containers_and_fresh_row_locals() {
        let fixture = include_str!("../../../../tests/fixtures/floats/row_sweeps.py");
        let source = &fixture[..fixture.find("def run").unwrap()];
        let specialized = |source: &str, plain_native| {
            compile(
                source,
                &CompileOptions {
                    plain_native,
                    ..CompileOptions::default()
                },
            )
            .unwrap()
            .contains("call i8 @float_row_sweep_")
        };
        assert!(specialized(source, false));
        assert!(!specialized(source, true));
        for change in [
            "out.append(scale)",
            "rows.pop()",
            "print(x)",
            "out[0] += _ * scale",
        ] {
            let s = source.replace("out[0] += x * factor", change);
            assert!(!specialized(&s, false), "{s}");
        }
    }
}
