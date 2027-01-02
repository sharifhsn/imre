//! Two-operand dispatch. Split on concrete record classes only. Scalars
//! share a residual operation and retain all existing numeric lowering.
use super::Writer;
use imre_analysis::{Analysis, Fact, Kind};
use imre_ir::*;

pub(super) struct Pairs {
    op: Operator,
    inputs: [Value; 2],
    left: Vec<Class>,
    right: Vec<Class>,
    // Row-major order. The last row and column retain all native inputs.
    schedules: Vec<Option<OperatorOrder>>,
}

fn classes(fact: &Fact) -> Option<(Vec<Class>, bool)> {
    let mut native = false;
    let mut classes = vec![];
    for k in fact.kinds.as_slice()? {
        if let Kind::Record(c) = k {
            classes.push(*c)
        } else {
            native = true
        }
    }
    Some((classes, native))
}

impl Pairs {
    pub(super) fn resolve(
        p: &Program,
        a: &Analysis,
        op: Operator,
        inputs: [Value; 2],
        facts: [&Fact; 2],
    ) -> Option<Self> {
        if !a.accepts_operator_left(op, facts[0]) {
            return None;
        }
        let (left, plain_l) = classes(facts[0])?;
        let (right, plain_r) = classes(facts[1])?;
        if left.is_empty() && right.is_empty() {
            return None;
        }
        let mut schedules = Vec::with_capacity((left.len() + 1) * (right.len() + 1));
        for i in 0..=left.len() {
            for j in 0..=right.len() {
                let l = left.get(i).copied();
                let r = right.get(j).copied();
                schedules.push(if (l.is_none() && !plain_l) || (r.is_none() && !plain_r) {
                    None
                } else {
                    a.operator_order(p, op, l, r)
                });
            }
        }
        schedules.iter().any(Option::is_some).then_some(Self {
            op,
            inputs,
            left,
            right,
            schedules,
        })
    }
}

impl Writer<'_> {
    /// Pass the tested value on both edges so the general narrowing
    /// machinery also removes the tested class on the residual path.
    pub(super) fn split(&mut self, src: Value, test: Op) -> ((BlockId, Value), (BlockId, Value)) {
        let mut target = || {
            let b = self.e.block();
            (b, self.e.param(b, self.loc))
        };
        let accept = target();
        let reject = target();
        let condition = self.emit(test, &[src]);
        let yes = self.e.edge(accept.0, &[src]);
        let no = self.e.edge(reject.0, &[src]);
        self.e
            .end(self.b, Term::Branch { condition, yes, no }, self.loc);
        (accept, reject)
    }

    fn cases(&mut self, mut src: Value, keys: &[Class]) -> Vec<(BlockId, Value)> {
        let mut arms = Vec::with_capacity(keys.len() + 1);
        for &class in keys {
            let (selected, rest) = self.split(src, Op::IsRecord(class));
            arms.push(selected);
            (self.b, src) = rest;
        }
        arms.push((self.b, src));
        arms
    }

    /// The sentinel continues the operation. An exception always leaves
    /// via the original instruction's unwind edge. An arbitrary successful
    /// comparison result must reach its consumer without truth coercion.
    fn try_hook(&mut self, hook: Protocol, x: Value, y: Value, invert: bool, join: BlockId) {
        let method = self.emit(Op::Special(hook), &[x]);
        let result = self.emit(Op::Call, &[method, y]);
        let ((next, _), (success, mut result)) =
            self.split(result, Op::IsBuiltin(Builtin::NotImplemented));
        self.b = success;
        if invert {
            result = self.emit(Op::Unary(Unary::Not), &[result]);
        }
        self.jump(join, result);
        self.b = next;
    }

    fn ordered(&mut self, order: OperatorOrder, x: Value, y: Value, join: BlockId) {
        use OperatorArm::*;
        self.emit(Op::CheckDispatch(order), &[x, y]);
        if order.inplace
            && let Operator::Augment(bin) = order.op
        {
            self.try_hook(Protocol::InPlace(bin), x, y, false, join);
        }
        for arm in [order.first, order.second].into_iter().flatten() {
            let right = matches!(arm, Right | NegateRight);
            let invert = matches!(arm, NegateLeft | NegateRight);
            let (receiver, arg) = if right { (y, x) } else { (x, y) };
            let hook = if invert {
                Protocol::Rich(Compare::Eq)
            } else {
                order.op.hook(right)
            };
            self.try_hook(hook, receiver, arg, invert, join);
        }
        match order.op {
            Operator::Compare(c @ (Compare::Eq | Compare::Ne)) => {
                let fallback = if c == Compare::Eq {
                    Compare::Is
                } else {
                    Compare::IsNot
                };
                let value = self.emit(Op::Compare(fallback), &[x, y]);
                self.jump(join, value);
            }
            _ => {
                let error = self.emit(Op::OperandError(order.op), &[x, y]);
                self.e.propagate(self.b, error, self.loc);
            }
        }
    }

    pub(super) fn pairs(&mut self, table: Pairs) -> Value {
        let join = self.e.block();
        let output = self.e.param(join, self.loc);
        let mut orders = table.schedules.into_iter();
        for (row, x) in self.cases(table.inputs[0], &table.left) {
            self.b = row;
            for (case, y) in self.cases(table.inputs[1], &table.right) {
                self.b = case;
                if let Some(order) = orders.next().expect("operand pair") {
                    self.ordered(order, x, y, join);
                } else {
                    let value = self.emit(table.op.operation(), &[x, y]);
                    self.jump(join, value);
                }
            }
        }
        self.b = join;
        output
    }
}
