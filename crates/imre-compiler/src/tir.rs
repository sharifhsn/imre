//! Typed integer representation decisions shared by the native backends.
//! A source ID names a checked operation; a clone retains the ID, not its range facts.
use crate::ir::{Binary, Expr, ExprKind, Module, Statement};
use crate::ranges::IntRange;
use serde::Serialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;
use std::path::Path;

pub(crate) type Origin = NonZeroU32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Arithmetic {
    Add,
    Subtract,
    Multiply,
}

impl Arithmetic {
    pub(crate) fn from_binary(op: Binary) -> Option<Self> {
        Some(match op {
            Binary::Add => Self::Add,
            Binary::Subtract => Self::Subtract,
            Binary::Multiply => Self::Multiply,
            _ => return None,
        })
    }

    pub(crate) fn binary(self) -> Binary {
        match self {
            Self::Add => Binary::Add,
            Self::Subtract => Binary::Subtract,
            Self::Multiply => Binary::Multiply,
        }
    }

    fn eval(self, x: i128, y: i128) -> i128 {
        match self {
            Self::Add => x + y,
            Self::Subtract => x - y,
            Self::Multiply => x * y,
        }
    }
}

/// Facts belong to the current post-specialization expressions, not to a source span.
#[derive(Clone, Copy, Serialize)]
pub(crate) struct Facts {
    pub left: Option<IntRange>,
    pub right: Option<IntRange>,
    pub result: Option<IntRange>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "representation", rename_all = "snake_case")]
pub(crate) enum IntegerTir {
    /// Check tags and overflow; a heap operand or overflow goes to the bigint runtime.
    GuardedTagged { op: Arithmetic },
    /// Both inputs and the mathematical result fit the signed 63-bit payload.
    Immediate {
        op: Arithmetic,
        left: IntRange,
        right: IntRange,
    },
}

impl IntegerTir {
    /// Both backends query the same immutable post-specialization IR at this site.
    pub(crate) fn at(expr: &Expr, ranges: &crate::ranges::RangeFacts<'_>) -> Option<(Self, Facts)> {
        use crate::ir::Type;
        let ExprKind::Binary(op, left, right, _) = &expr.kind else {
            return None;
        };
        if [left.ty, right.ty, expr.ty] != [Type::Int; 3] {
            return None;
        }
        let facts = Facts {
            left: ranges.integer(left),
            right: ranges.integer(right),
            result: ranges.integer(expr),
        };
        Some((Self::lower(Arithmetic::from_binary(*op)?, facts), facts))
    }

    pub(crate) fn lower(op: Arithmetic, facts: Facts) -> Self {
        const MIN: i128 = -(1_i128 << 62);
        const MAX: i128 = (1_i128 << 62) - 1;
        if let (Some(left), Some(right), Some(_)) = (facts.left, facts.right, facts.result) {
            let valid = |r: IntRange| {
                r.min <= r.max && MIN <= i128::from(r.min) && i128::from(r.max) <= MAX
            };
            // Each operation is affine in either operand with the other held fixed.
            // Hence extrema on the interval rectangle occur among these four corners.
            if valid(left)
                && valid(right)
                && [left.min, left.max].into_iter().all(|x| {
                    [right.min, right.max]
                        .into_iter()
                        .all(|y| (MIN..=MAX).contains(&op.eval(x.into(), y.into())))
                })
            {
                return Self::Immediate { op, left, right };
            }
        }
        Self::GuardedTagged { op }
    }
}

#[derive(Clone, Eq, PartialEq, Hash, Serialize)]
pub(crate) struct SourceOp {
    pub file: String,
    pub bytes: [u32; 2],
    pub line: u32,
    pub syntax: String,
    pub operation: Arithmetic,
    pub ty_scalar_queries: [Option<String>; 2],
    /// Local slots when the checked operands are local reads. Other operands have no slot.
    pub checked_inputs: [Option<usize>; 2],
}

#[derive(Default)]
struct Trace {
    ids: HashMap<SourceOp, Origin>,
    sources: Vec<SourceOp>,
    passes: Vec<Value>,
    emissions: Vec<Value>,
    snapshots: Vec<Value>,
}

thread_local! { static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) }; }

pub(crate) fn source(make: impl FnOnce() -> SourceOp) -> Option<Origin> {
    TRACE.with_borrow_mut(|slot| {
        let trace = slot.as_mut()?;
        let source = make();
        if let Some(&id) = trace.ids.get(&source) {
            return Some(id);
        }
        let id = Origin::new(u32::try_from(trace.sources.len() + 1).expect("source ID overflow"))
            .unwrap();
        trace.ids.insert(source.clone(), id);
        trace.sources.push(source);
        Some(id)
    })
}

/// A projection of the checked IR for source-bearing functions. Opaque nodes
/// have no invented children or semantics. The full compiler still owns them.
fn checked_value(expr: &Expr) -> Value {
    let value = match &expr.kind {
        ExprKind::Local(slot) => json!({"read":slot}),
        ExprKind::Int(n) => json!({"integer":n}),
        ExprKind::Binary(op, left, right, origin) => json!({
            "binary":op.protocol(), "origin":origin, "operands":[checked_value(left),checked_value(right)]}),
        ExprKind::Compare(values, ops) => {
            json!({"compare":ops.iter().map(|op|format!("{op:?}")).collect::<Vec<_>>(),
            "operands":values.iter().map(checked_value).collect::<Vec<_>>()})
        }
        ExprKind::Scope { body, value, clear } => {
            json!({"scope":suite(body),"value":checked_value(value),"clear":clear})
        }
        _ => json!({"opaque":true}),
    };
    json!({"type":format!("{:?}",expr.ty),"value":value})
}

fn suite(stmts: &[Statement]) -> Vec<Value> {
    stmts.iter().map(|s| match s {
        Statement::Assign(slot,v) => json!({"assign":slot,"value":checked_value(v)}),
        Statement::Return(v) => json!({"return":checked_value(v)}),
        Statement::Clear(slot) => json!({"clear":slot}),
        Statement::If(test,yes,no) => json!({"if":checked_value(test),"then":suite(yes),"else":suite(no)}),
        Statement::For {target,cursor,stop,step,args,body,orelse} => json!({
            "for":target,"controls":[cursor,stop,step],"arguments":args.iter().map(checked_value).collect::<Vec<_>>(),
            "body":suite(body),"else":suite(orelse)}),
        Statement::Scope {body,clear} => json!({"scope":suite(body),"clear":clear}),
        Statement::Expr(v) => json!({"evaluate":checked_value(v)}),
        _ => json!({"opaque":true}),
    }).collect()
}

pub(crate) fn checkpoint(module: &Module, pass: &str) {
    TRACE.with_borrow_mut(|slot| {
        let Some(trace) = slot else { return };
        let mut counts = BTreeMap::<Origin,usize>::new();
        let mut projection=Vec::new();
        for (i,function) in module.functions.iter().chain(std::iter::once(&module.entry)).enumerate() {
            let mut sourced=false;
            crate::ir::walk_expressions(&function.body,&mut |e| {
                if let ExprKind::Binary(_,_,_,Some(id)) = e.kind {
                    *counts.entry(id).or_default() += 1;
                    sourced=true;
                }
            });
            if sourced {
                projection.push(json!({"function":if i==module.functions.len() {"main".into()}else{format!("fn_{i}")},
                    "parameters":function.params,"result_type":format!("{:?}",function.returns),
                    "locals":function.locals.iter().map(|ty|format!("{ty:?}")).collect::<Vec<_>>(),"body":suite(&function.body)}));
            }
        }
        let snapshot=json!(projection);
        if trace.snapshots.last()!=Some(&snapshot){trace.snapshots.push(snapshot)}
        trace.passes.push(json!({"pass":pass,"snapshot":trace.snapshots.len()-1,"origin_occurrences":counts}));
    });
}

pub(crate) fn emission(make: impl FnOnce() -> Value) -> Option<usize> {
    TRACE.with_borrow_mut(|slot| {
        let trace = slot.as_mut()?;
        let id = trace.emissions.len();
        trace.emissions.push(make());
        Some(id)
    })
}

/// Run the ordinary, uncached whole-program compiler. Capture only during this call.
pub fn explain_file(path: &Path) -> Result<Value, String> {
    explain("llvm", "llvm_ir", || {
        Ok(crate::compile_file(path, None, &crate::CompileOptions::default())?.llvm_ir)
    })
}

/// Capture the same origins and decisions on the host object path.
#[cfg(feature = "cranelift")]
pub fn explain_cranelift(path: &Path) -> Result<Value, String> {
    explain("cranelift", "clif", || {
        let (_, _, clif) =
            crate::compile_cranelift(path, None, &crate::CompileOptions::default(), true)?;
        Ok(clif)
    })
}

fn explain(
    backend: &str,
    key: &str,
    emit: impl FnOnce() -> Result<String, String>,
) -> Result<Value, String> {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            TRACE.with_borrow_mut(|t| *t = None);
        }
    }
    TRACE.with_borrow_mut(|t| {
        if t.is_some() {
            return Err("nested Imre explanation".to_owned());
        }
        *t = Some(Trace::default());
        Ok(())
    })?;
    let _restore = Restore;
    let text = emit()?;
    let trace = TRACE.take().expect("active explanation");
    let sources: Vec<_> = trace
        .sources
        .iter()
        .enumerate()
        .map(|(i, site)| json!({"id":i+1,"source":site}))
        .collect();
    Ok(
        json!({"schema":"imre.tir/1","scope":"fixed exact integer add/subtract/multiply; other operations can bypass TIR",
        "sources":sources,"checked_ir_snapshots":trace.snapshots,"passes":trace.passes,"emissions":trace.emissions,"backend":backend,(key):text}),
    )
}
