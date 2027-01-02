//! Fuse a private sequence of fresh records, row updates and an ordered
//! reduction. Replay ordinary SSA calls. Neither the arithmetic nor the
//! physical representation of a field enters this transformation.
use imre_analysis::Analysis;
use imre_ir::*;

mod schedule;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    Parameter(Value),
    Constant(Symbol),
}

#[derive(Clone, Copy)]
struct Apply {
    lookup: Op,
    loc: Span,
}

impl Apply {
    fn invoke(self, e: &mut Builder, b: BlockId, operands: &[Value]) -> Value {
        let receiver = usize::from(matches!(self.lookup, Op::Get(_)));
        let target = e.emit(b, self.lookup, &operands[..receiver], self.loc);
        let mut args = vec![target];
        args.extend_from_slice(&operands[receiver..]);
        e.emit(b, Op::Call, &args, self.loc)
    }
}

struct Pipeline {
    bound: Count,
    build: Apply,
    maps: Vec<Apply>,
    reduce: Apply,
}

impl Pipeline {
    fn row(&self, e: &mut Builder, b: BlockId, index: Value) -> Value {
        let row = self.build.invoke(e, b, &[index]);
        for update in &self.maps {
            update.invoke(e, b, &[row]);
        }
        row
    }

    fn rewrite(&self, body: &Body, zero: Symbol, one: Symbol) -> Result<Builder, String> {
        let mut e = Builder::edit(body);
        // Preserve the original empty, negative and oversized cases,
        // including seed indexing and list-size errors. The normal arm
        // constructs the seed separately. Its identity can escape, while
        // the remaining fresh rows can reuse one nonescaping frame slot.
        let slow = e.guard_entry()?;
        let entry = Body::ENTRY;
        let loc = body.end_span(entry);
        let count = match self.bound {
            Count::Parameter(v) => v,
            Count::Constant(n) => e.emit(entry, Op::Int(n), &[], loc),
        };
        let nonnegative = e.emit(entry, Op::FitsIndex(u32::MAX), &[count], loc);
        let test = e.block();
        let yes = e.edge(test, &[count]);
        let no = e.edge(slow, &[]);
        e.end(
            entry,
            Term::Branch {
                condition: nonnegative,
                yes,
                no,
            },
            loc,
        );
        let limit = e.param(test, loc);
        let positive = e.emit(test, Op::Truth, &[limit], loc);
        let start = e.block();
        let yes = e.edge(start, &[]);
        let no = e.edge(slow, &[]);
        e.end(
            test,
            Term::Branch {
                condition: positive,
                yes,
                no,
            },
            loc,
        );
        let first = e.emit(start, Op::Int(zero), &[], loc);
        let seed = self.row(&mut e, start, first);
        let range = e.emit(start, Op::Builtin(Builtin::Range), &[], loc);
        let one = e.emit(start, Op::Int(one), &[], loc);
        let rest = e.emit(start, Op::Call, &[range, one, limit], loc);
        let cursor = e.emit(start, Op::Iter, &[rest], loc);
        let head = e.block();
        let edge = e.edge(head, &[seed]);
        e.end(start, Term::Jump(edge), loc);
        let acc = e.param(head, loc);
        let step = e.emit(head, Op::Advance, &[cursor], loc);
        let condition = e.emit(head, Op::Ready, &[step], loc);
        let live = e.block();
        let done = e.block();
        let yes = e.edge(live, &[]);
        let no = e.edge(done, &[]);
        e.end(head, Term::Branch { condition, yes, no }, loc);
        let index = e.emit(live, Op::Item, &[step], loc);
        let row = self.row(&mut e, live, index);
        let next = self.reduce.invoke(&mut e, live, &[acc, row]);
        let edge = e.edge(head, &[next]);
        e.end(live, Term::Jump(edge), loc);
        e.end(done, Term::Return(acc), self.reduce.loc);
        Ok(e)
    }
}

pub(super) fn rewrite(
    p: &Program,
    a: &Analysis,
    f: Func,
    g: &Graph,
    zero: Symbol,
    one: Symbol,
) -> Result<Option<Builder>, String> {
    let Some(plan) = schedule::prove(p, a, f, g) else {
        return Ok(None);
    };
    plan.rewrite(&p.function(f).body, zero, one).map(Some)
}
