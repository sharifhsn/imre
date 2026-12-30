//! Recognize counted sweeps over immutable tuples of doubles and float
//! lists. Track a projection by its tuple path. Only scalar operations
//! and fixed-index updates of unboxed elements may enter the row loop.
use super::*;

pub(super) struct Plan {
    pub count: usize,
    pub scans: Vec<Scan>,
}

pub(super) struct Scan {
    pub source: usize,
    pub columns: Vec<Column>,
    pub ops: Vec<Op>,
}

pub(super) struct Column {
    pub path: Vec<usize>,
    /// None for a scalar tuple field. A list must have at least this
    /// many elements, or exactly this many for an unpacking assignment.
    pub size: Option<(usize, bool)>,
}

#[derive(Clone, Copy)]
pub(super) enum Number {
    Argument(usize),
    Field(usize),
    Literal(f64),
    Computed(usize),
}

pub(super) enum Op {
    Load(usize, usize),
    Arithmetic(&'static str, Number, Number),
    Power(Number, f64),
    Update(usize, usize, &'static str, Number),
}

fn arithmetic(op: Binary) -> Option<&'static str> {
    match op {
        Binary::Add => Some("fadd"),
        Binary::Subtract => Some("fsub"),
        Binary::Multiply => Some("fmul"),
        _ => None,
    }
}

fn local(e: &Expr) -> Option<usize> {
    match e.kind {
        ExprKind::Local(i) => Some(i),
        _ => None,
    }
}

fn constant(e: &Expr) -> Option<f64> {
    match &e.kind {
        ExprKind::Float(x) if x.is_finite() => Some(*x),
        ExprKind::Unary(UnaryOp::USub, x) => Some(-constant(x)?),
        ExprKind::Unary(UnaryOp::UAdd, x) => constant(x),
        _ => None,
    }
}

fn index(e: &Expr) -> Option<usize> {
    usize::try_from(e.tagged_integer_literal()?)
        .ok()
        .filter(|i| *i < 256)
}

#[derive(Clone)]
enum Binding {
    Tuple(Vec<usize>),
    List(usize),
    Len(usize),
    Scalar(Number),
}

struct Builder<'a> {
    module: &'a Module,
    function: &'a Function,
    slots: Vec<Option<Binding>>,
    iterator: usize,
    cursor: usize,
    advanced: bool,
    scan: Scan,
}

impl Builder<'_> {
    fn number(&mut self, value: &Expr) -> Option<Number> {
        let Binding::Scalar(n) = self.value(value)? else {
            return None;
        };
        Some(n)
    }

    fn list(&self, value: &Expr) -> Option<usize> {
        let Binding::List(i) = self.slots[local(value)?].as_ref()? else {
            return None;
        };
        Some(*i)
    }

    fn clear(&mut self, slots: &[usize]) -> Option<()> {
        for &i in slots {
            if i == self.iterator || i == self.cursor || self.function.params.contains(&i) {
                return None;
            }
            self.slots[i] = None;
        }
        Some(())
    }

    fn operation(&mut self, op: Op) -> Binding {
        let n = self.scan.ops.len();
        self.scan.ops.push(op);
        Binding::Scalar(Number::Computed(n))
    }

    fn value(&mut self, e: &Expr) -> Option<Binding> {
        match &e.kind {
            ExprKind::Local(i) => self.slots[*i].clone(),
            ExprKind::Scope { body, value, clear } if body.is_empty() => {
                let result = self.value(value)?;
                self.clear(clear)?;
                Some(result)
            }
            ExprKind::Builtin(Builtin::SequenceGetInBounds, args)
                if !self.advanced
                    && local(&args[0]) == Some(self.iterator)
                    && local(&args[1]) == Some(self.cursor) =>
            {
                Some(Binding::Tuple(Vec::new()))
            }
            ExprKind::Field(receiver, field) if matches!(receiver.ty, Type::Tuple(_)) => {
                let Binding::Tuple(mut path) = self.value(receiver)? else {
                    return None;
                };
                path.push(*field);
                if path.len() > 8 {
                    return None;
                }
                if matches!(e.ty, Type::Tuple(_)) {
                    return Some(Binding::Tuple(path));
                }
                let i = self.scan.columns.len();
                let (binding, size) = if e.ty == Type::Float {
                    (Binding::Scalar(Number::Field(i)), None)
                } else if self.module.types.element(e.ty) == Some(Type::Float) {
                    (Binding::List(i), Some((0, false)))
                } else {
                    return None;
                };
                self.scan.columns.push(Column { path, size });
                Some(binding)
            }
            ExprKind::Builtin(Builtin::Len, args) => Some(Binding::Len(self.list(&args[0])?)),
            ExprKind::Builtin(Builtin::ListGet(_) | Builtin::SequenceGetInBounds, args) => {
                let col = self.list(&args[0])?;
                let at = index(&args[1])?;
                self.require(col, at + 1, false)?;
                Some(self.operation(Op::Load(col, at)))
            }
            ExprKind::Binary(op, a, b, _) if e.ty == Type::Float => {
                let x = self.number(a)?;
                let y = self.number(b)?;
                Some(self.operation(Op::Arithmetic(arithmetic(*op)?, x, y)))
            }
            ExprKind::Builtin(Builtin::NonnegativePower, args) => {
                let base = self.number(&args[0])?;
                Some(self.operation(Op::Power(base, constant(&args[1])?)))
            }
            _ => Some(Binding::Scalar(Number::Literal(constant(e)?))),
        }
    }

    fn require(&mut self, col: usize, length: usize, exact: bool) -> Option<()> {
        let (old, fixed) = self.scan.columns[col].size.as_mut()?;
        if (*fixed && length > *old) || (exact && length < *old) {
            return None;
        }
        *old = length.max(*old);
        *fixed |= exact;
        Some(())
    }

    fn suite(&mut self, body: &[Statement]) -> Option<()> {
        for s in body {
            match s {
                Statement::Scope { body, clear } => {
                    self.suite(body)?;
                    self.clear(clear)?;
                }
                Statement::Clear(i) => self.clear(&[*i])?,
                Statement::Assign(i, rhs) if *i == self.cursor && !self.advanced => {
                    let ExprKind::Binary(Binary::Add, a, b, _) = &rhs.kind else {
                        return None;
                    };
                    if local(a) != Some(*i) || b.tagged_integer_literal() != Some(1) {
                        return None;
                    }
                    self.advanced = true;
                }
                Statement::Assign(i, rhs)
                    if *i != self.cursor
                        && *i != self.iterator
                        && !self.function.params.contains(i)
                        && rhs.ty == self.function.locals[*i] =>
                {
                    self.slots[*i] = Some(self.value(rhs)?);
                }
                // On the fast path the comparison is false. A mismatch
                // retries before any updates, preserving the first error.
                Statement::If(test, _, no) if no.is_empty() => {
                    let ExprKind::Compare(args, ops) = &test.kind else {
                        return None;
                    };
                    let ([length, expected], [CmpOp::Lt | CmpOp::Gt | CmpOp::NotEq]) =
                        (args.as_slice(), ops.as_slice())
                    else {
                        return None;
                    };
                    let Binding::Len(col) = self.slots[local(length)?].as_ref()? else {
                        return None;
                    };
                    self.require(*col, index(expected)?, true)?;
                }
                Statement::AugmentItem(receiver, at, op, value) => {
                    let col = self.list(receiver)?;
                    let at = index(at)?;
                    self.require(col, at + 1, false)?;
                    let rhs = self.number(value)?;
                    self.scan
                        .ops
                        .push(Op::Update(col, at, arithmetic(*op)?, rhs));
                }
                _ => return None,
            }
        }
        Some(())
    }
}

impl Scan {
    fn analyze(module: &Module, f: &Function, statement: &Statement) -> Option<Self> {
        let Statement::Scope { body, clear } = statement else {
            return None;
        };
        let [
            Statement::Assign(iterator, source),
            Statement::Assign(cursor, start),
            Statement::While(test, steps, done),
        ] = body.as_slice()
        else {
            return None;
        };
        let parameter = local(source)?;
        let ExprKind::Compare(args, ops) = &test.kind else {
            return None;
        };
        let [lhs, rhs] = args.as_slice() else {
            return None;
        };
        let ExprKind::Builtin(Builtin::Len, values) = &rhs.kind else {
            return None;
        };
        if !f.params.contains(&parameter)
            || !matches!(module.types.element(source.ty), Some(Type::Tuple(_)))
            || start.tagged_integer_literal() != Some(0)
            || !done.is_empty()
            || local(lhs)? != *cursor
            || ops.as_slice() != [CmpOp::Lt]
            || local(&values[0])? != *iterator
            || !clear.contains(iterator)
            || !clear.contains(cursor)
        {
            return None;
        }
        let mut slots = vec![None; f.locals.len()];
        for &i in &f.params {
            if f.locals[i] == Type::Float {
                slots[i] = Some(Binding::Scalar(Number::Argument(i)));
            }
        }
        let mut builder = Builder {
            module,
            function: f,
            slots,
            iterator: *iterator,
            cursor: *cursor,
            advanced: false,
            scan: Scan {
                source: parameter,
                columns: Vec::new(),
                ops: Vec::new(),
            },
        };
        builder.suite(steps)?;
        (builder.advanced
            && builder
                .scan
                .ops
                .iter()
                .any(|op| matches!(op, Op::Update(..))))
        .then_some(builder.scan)
    }
}

impl Plan {
    pub(super) fn analyze(m: &Module, f: &Function) -> Option<Self> {
        if f.returns != Type::None || f.locals.len() > 256 {
            return None;
        }
        let [Statement::Scope { body, .. }] = f.body.as_slice() else {
            return None;
        };
        let [
            Statement::For {
                args, body, orelse, ..
            },
        ] = body.as_slice()
        else {
            return None;
        };
        let [limit] = args.as_slice() else {
            return None;
        };
        let count = local(limit)?;
        if !f.params.contains(&count)
            || limit.ty != Type::Int
            || !orelse.is_empty()
            || body.is_empty()
            || body.len() > 8
        {
            return None;
        }
        // A loop target that replaces a parameter invalidates its value
        // for this or a subsequent sweep, even on an early exit.
        let mut stable = true;
        ir::walk_writes(&f.body, |i, _| stable &= !f.params.contains(&i));
        if !stable {
            return None;
        }
        let scans = body
            .iter()
            .map(|s| Scan::analyze(m, f, s))
            .collect::<Option<Vec<_>>>()?;
        // Bound all per-call stack storage independent of the input sizes.
        (scans.iter().map(|s| s.columns.len()).sum::<usize>() <= 24)
            .then_some(Self { count, scans })
    }
}
