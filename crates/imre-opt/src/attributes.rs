//! Resolve constant names into ordinary semantic operations. Missing
//! attributes are an exceptional edge, never a property of a type hint.
use imre_analysis::{Frame, Kind};
use imre_ir::{
    BlockId, Body, Builder, Builtin, Compare, CopyFlow, ErrorClass, Op, Span, Symbol, Term, Value,
};

#[derive(Clone, Copy)]
enum Read {
    Required,
    Present,
    Default(Value),
}

pub(super) struct Attribute {
    base: Value,
    key: Value,
    names: Vec<Symbol>,
    last: Symbol,
    operation: Operation,
}
#[derive(Clone, Copy)]
enum Operation {
    Read(Read),
    Set(Value),
    Delete,
}

pub(super) fn resolve(
    fr: &Frame,
    body: &Body,
    v: Value,
    copies: &mut Option<CopyFlow>,
) -> Option<Attribute> {
    if body.op(v) != Op::Call {
        return None;
    }
    let &[target, base, key, ref rest @ ..] = body.args(v) else {
        return None;
    };
    let Kind::Native(id) = fr.fact(target).kind()? else {
        return None;
    };
    let operation = match (id, rest) {
        (Builtin::GetAttr, []) => Operation::Read(Read::Required),
        (Builtin::GetAttr, &[fallback]) => Operation::Read(Read::Default(fallback)),
        (Builtin::HasAttr, []) => Operation::Read(Read::Present),
        (Builtin::SetAttr, &[value]) => Operation::Set(value),
        (Builtin::DelAttr, []) => Operation::Delete,
        _ => return None,
    };
    // A literal in a provisional solve can change if other expansions
    // discover global writers. Prove the set from all SSA producers.
    let source = fr.origin(key);
    let mut names = Vec::new();
    let last = match body.op(source) {
        Op::Str(name) => name,
        Op::Param if !body.params(Body::ENTRY).contains(&source) => {
            let graph = copies.get_or_insert_with(|| body.copy_flow());
            for origin in graph.definitions(source, 64)? {
                let Op::Str(name) = body.op(origin) else {
                    return None;
                };
                if !names.contains(&name) {
                    // Each alternative includes its own exceptional path.
                    if names.len() == 8 {
                        return None;
                    }
                    names.push(name);
                }
            }
            names.pop()?
        }
        _ => return None,
    };
    Some(Attribute {
        base,
        key,
        names,
        last,
        operation,
    })
}

fn finish(e: &mut Builder, b: BlockId, exit: BlockId, result: Value, loc: Span) {
    let edge = e.edge(exit, &[result]);
    e.end(b, Term::Jump(edge), loc);
}

impl Attribute {
    pub(super) fn apply(self, e: &mut Builder, mut b: BlockId, exit: BlockId, loc: Span) {
        // Every producer is an exact string. Comparison cannot call
        // user code. The last remaining name requires no test.
        for &name in &self.names {
            let literal = e.emit(b, Op::Str(name), &[], loc);
            let condition = e.emit(b, Op::Compare(Compare::Eq), &[self.key, literal], loc);
            let hit = e.block();
            let other = e.block();
            let yes = e.edge(hit, &[]);
            let no = e.edge(other, &[]);
            e.end(b, Term::Branch { condition, yes, no }, loc);
            self.at_name(e, hit, exit, loc, name);
            b = other;
        }
        self.at_name(e, b, exit, loc, self.last);
    }

    fn at_name(&self, e: &mut Builder, b: BlockId, exit: BlockId, loc: Span, name: Symbol) {
        let base = self.base;
        let result = match self.operation {
            Operation::Set(value) => e.emit(b, Op::Set(name), &[base, value], loc),
            Operation::Delete => e.emit(b, Op::Delete(name), &[base], loc),
            Operation::Read(Read::Required) => e.emit(b, Op::Get(name), &[base], loc),
            Operation::Read(read) => {
                // The fallback argument has already run. Protect only
                // lookup, including descriptor execution on a later solve.
                let catch = e.block();
                let handler = e.edge(catch, &[]);
                let value = e.catch(b, Op::Get(name), &[base], loc, handler);
                let success = if matches!(read, Read::Present) {
                    e.emit(b, Op::Bool(true), &[], loc)
                } else {
                    value
                };
                finish(e, b, exit, success, loc);

                let pending = e.emit(catch, Op::Exception, &[], loc);
                let class = e.emit(
                    catch,
                    Op::Builtin(Builtin::Error(ErrorClass::AttributeError)),
                    &[],
                    loc,
                );
                let condition = e.emit(catch, Op::Handles, &[pending, class], loc);
                let missing = e.block();
                let propagate = e.block();
                let yes = e.edge(missing, &[]);
                let no = e.edge(propagate, &[]);
                e.end(catch, Term::Branch { condition, yes, no }, loc);
                e.propagate(propagate, pending, loc);

                let fallback = match read {
                    Read::Default(value) => value,
                    Read::Present => e.emit(missing, Op::Bool(false), &[], loc),
                    Read::Required => unreachable!(),
                };
                finish(e, missing, exit, fallback, loc);
                return;
            }
        };
        finish(e, b, exit, result, loc);
    }
}
