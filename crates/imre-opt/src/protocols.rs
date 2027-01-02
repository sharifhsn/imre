//! Expand implicit operations using the same dynamic call instruction,
//! argument binding, return facts and call graph as explicit invocations.
//! A higher priority hook can invalidate an earlier fallback. The final
//! solve and the physical verifier both check the chosen signature.
use imre_analysis::{Analysis, Fact, Frame, Kind, Resolution};
use imre_ir::*;
mod operators;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rule {
    class: Class,
    call: Invocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Invocation {
    Unary(Protocol),
    Hook {
        hook: Protocol,
        contract: Contract,
        truth: bool,
        invert: bool,
    },
    Property(Symbol, Accessor, Option<Value>),
}

#[derive(Clone, Copy)]
enum Goal {
    Unary(Unary),
    Text(Presentation),
    Length,
    Truth(bool),
    Property(Symbol, Accessor, Option<Value>),
}

impl Goal {
    fn resolve(self, p: &Program, a: &Analysis, src: &Fact) -> Option<Route> {
        let rules: Vec<_> = src
            .kinds
            .as_slice()?
            .iter()
            .filter_map(|&k| {
                let Kind::Record(c) = k else { return None };
                self.on_class(p, a, c)
            })
            .collect();
        (!rules.is_empty()).then_some(Route { goal: self, rules })
    }
    fn on_class(self, p: &Program, a: &Analysis, c: Class) -> Option<Rule> {
        let missing = |name| a.special(p, c, name) == Resolution::Absent;
        let (hook, contract) = match self {
            Goal::Unary(op) => {
                let hook = match op {
                    Unary::Neg => Protocol::Negative,
                    Unary::Pos => Protocol::Positive,
                    Unary::Invert => Protocol::Invert,
                    Unary::Not => return None,
                };
                return matches!(a.protocol(p, c, hook), Resolution::Fixed(_)).then_some(Rule {
                    class: c,
                    call: Invocation::Unary(hook),
                });
            }
            Goal::Property(n, field, value) => {
                a.property(p, c, n)?;
                return Some(Rule {
                    class: c,
                    call: Invocation::Property(n, field, value),
                });
            }
            Goal::Text(Presentation::Default) if missing("__format__") => {
                (Protocol::DefaultStr, Contract::Text(Presentation::Str))
            }
            Goal::Text(Presentation::Default) => {
                (Protocol::Format, Contract::Text(Presentation::Default))
            }
            Goal::Text(Presentation::Str) => (Protocol::Str, Contract::Text(Presentation::Str)),
            Goal::Text(mode) => (Protocol::Repr, Contract::Text(mode)),
            Goal::Length => (Protocol::Length, Contract::Length),
            Goal::Truth(_) if missing("__bool__") => (Protocol::TruthLength, Contract::Length),
            Goal::Truth(_) => (Protocol::Bool, Contract::Bool),
        };
        if !matches!(a.protocol(p, c, hook), Resolution::Fixed(_)) {
            return None;
        }
        Some(Rule {
            class: c,
            call: Invocation::Hook {
                hook,
                contract,
                truth: matches!(self, Goal::Truth(_)),
                invert: matches!(self, Goal::Truth(true)),
            },
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Literals {
    space: Symbol,
    newline: Symbol,
    empty: Symbol,
}

struct Route {
    goal: Goal,
    rules: Vec<Rule>,
}

enum Expansion {
    Binary(operators::Pairs),
    Value(Value, Route),
    Print {
        items: Vec<(Value, Option<Route>)>,
        sep: Option<Value>,
        end: Option<Value>,
    },
}

pub(super) struct ProtocolUse(Expansion);

pub(super) fn resolve(
    p: &Program,
    a: &Analysis,
    fr: &Frame,
    body: &Body,
    v: Value,
    target: Option<Builtin>,
) -> Option<ProtocolUse> {
    expansion(p, a, fr, body, v, target).map(ProtocolUse)
}
fn expansion(
    p: &Program,
    a: &Analysis,
    fr: &Frame,
    body: &Body,
    v: Value,
    target: Option<Builtin>,
) -> Option<Expansion> {
    let args = body.args(v);
    let direct = |goal: Goal, x| Some(Expansion::Value(x, goal.resolve(p, a, fr.fact(x))?));
    if let Some((name, field)) = Accessor::from_op(body.op(v)) {
        return direct(Goal::Property(name, field, args.get(1).copied()), args[0]);
    }
    if let Some(op) = Operator::from_op(body.op(v)) {
        let [x, y] = *args else { return None };
        return operators::Pairs::resolve(p, a, op, [x, y], [fr.fact(x), fr.fact(y)])
            .map(Expansion::Binary);
    }
    let keys: &[Symbol] = match body.op(v) {
        Op::Format(mode) => return direct(Goal::Text(mode), args[0]),
        Op::Truth => return direct(Goal::Truth(false), args[0]),
        Op::Unary(Unary::Not) => return direct(Goal::Truth(true), args[0]),
        Op::Unary(op) => return direct(Goal::Unary(op), args[0]),
        Op::Call => &[],
        Op::CallNamed(k) => &p.keywords[k.index()],
        _ => return None,
    };
    let target = target?;
    let args = &args[1..];
    if target != Builtin::Print {
        let [x] = args else { return None };
        if !keys.is_empty() {
            return None;
        }
        return direct(
            match target {
                Builtin::Str => Goal::Text(Presentation::Str),
                Builtin::Repr => Goal::Text(Presentation::Repr),
                Builtin::Ascii => Goal::Text(Presentation::Ascii),
                Builtin::Len => Goal::Length,
                Builtin::Bool => Goal::Truth(false),
                _ => return None,
            },
            *x,
        );
    }
    let (positional, named) = args.split_at(args.len().checked_sub(keys.len())?);
    if keys.is_empty()
        && !positional.iter().any(|&x| {
            fr.fact(x)
                .kinds
                .as_slice()
                .is_some_and(|k| k.iter().any(|tag| matches!(tag, Kind::Record(_))))
        })
    {
        return None;
    }
    let (mut sep, mut end) = (None, None);
    for (&key, &value) in keys.iter().zip(named) {
        let place = match p.name(key) {
            "sep" => &mut sep,
            "end" => &mut end,
            _ => return None,
        };
        *place = Some(value);
    }
    let mut items = Vec::with_capacity(positional.len());
    for &x in positional {
        let rule = Goal::Text(Presentation::Str).resolve(p, a, fr.fact(x));
        items.push((x, rule));
    }
    (!keys.is_empty() || items.iter().any(|(_, rule)| rule.is_some())).then_some(Expansion::Print {
        items,
        sep,
        end,
    })
}

struct Writer<'a> {
    e: &'a mut Builder,
    b: BlockId,
    loc: Span,
    literals: Literals,
}
impl Writer<'_> {
    fn emit(&mut self, op: Op, args: &[Value]) -> Value {
        self.e.emit(self.b, op, args, self.loc)
    }
    fn jump(&mut self, to: BlockId, arg: Value) {
        let edge = self.e.edge(to, &[arg]);
        self.e.end(self.b, Term::Jump(edge), self.loc);
    }

    fn invoke(&mut self, src: Value, rule: Rule) -> Value {
        let (hook, contract, truth, invert) = match rule.call {
            Invocation::Unary(hook) => {
                let method = self.emit(Op::Special(hook), &[src]);
                return self.emit(Op::Call, &[method]);
            }
            Invocation::Property(name, field, arg) => {
                let function = self.emit(field.select(name), &[src]);
                let result = if let Some(value) = arg {
                    self.emit(Op::Call, &[function, src, value])
                } else {
                    self.emit(Op::Call, &[function, src])
                };
                // CPython discards any value returned by __set__ or __delete__.
                return if field == Accessor::Get {
                    result
                } else {
                    self.emit(Op::None, &[])
                };
            }
            Invocation::Hook {
                hook,
                contract,
                truth,
                invert,
            } => (hook, contract, truth, invert),
        };
        let method = self.emit(Op::Special(hook), &[src]);
        let ret = if hook == Protocol::Format {
            let empty = self.emit(Op::Str(self.literals.empty), &[]);
            self.emit(Op::Call, &[method, empty])
        } else {
            self.emit(Op::Call, &[method])
        };
        let mut result = self.emit(Op::Require(contract), &[ret]);
        if truth && contract == Contract::Length {
            result = self.emit(Op::Truth, &[result]);
        }
        if invert {
            result = self.emit(Op::Unary(Unary::Not), &[result]);
        }
        result
    }

    /// Each arm has a single class and ABI. Re-solving can expose
    /// additional alternatives through side effects of the callees.
    /// Keep the original operation on the residual edge for those
    /// alternatives. A closed input makes that edge unreachable.
    fn value(&mut self, mut src: Value, route: Route) -> Value {
        let join = self.e.block();
        let output = self.e.param(join, self.loc);
        for rule in route.rules {
            let ((accepted, receiver), residual) = self.split(src, Op::IsRecord(rule.class));
            self.b = accepted;
            let success = self.invoke(receiver, rule);
            self.jump(join, success);
            (self.b, src) = residual;
        }
        let fallback = match route.goal {
            Goal::Unary(op) => self.emit(Op::Unary(op), &[src]),
            Goal::Property(n, field, arg) => {
                if let Some(v) = arg {
                    self.emit(field.operation(n), &[src, v])
                } else {
                    self.emit(field.operation(n), &[src])
                }
            }
            Goal::Text(mode) => self.emit(Op::Format(mode), &[src]),
            Goal::Truth(true) => self.emit(Op::Unary(Unary::Not), &[src]),
            Goal::Truth(false) => self.emit(Op::Truth, &[src]),
            Goal::Length => {
                let len = self.emit(Op::Builtin(Builtin::Len), &[]);
                self.emit(Op::Call, &[len, src])
            }
        };
        self.jump(join, fallback);
        self.b = join;
        output
    }

    fn apply(&mut self, expansion: Expansion, exit: BlockId) {
        let result = match expansion {
            Expansion::Binary(pairs) => self.pairs(pairs),
            Expansion::Value(x, rule) => self.value(x, rule),
            Expansion::Print { items, sep, end } => {
                // All argument expressions are complete. Actual writes
                // must interleave with conversions and their side effects.
                let sep = match sep {
                    Some(s) => self.emit(Op::Require(Contract::Delimiter { end: false }), &[s]),
                    None => self.emit(Op::Str(self.literals.space), &[]),
                };
                let end = match end {
                    Some(s) => self.emit(Op::Require(Contract::Delimiter { end: true }), &[s]),
                    None => self.emit(Op::Str(self.literals.newline), &[]),
                };
                for (i, (x, rule)) in items.into_iter().enumerate() {
                    if i > 0 {
                        self.emit(Op::Output, &[sep]);
                    }
                    let shown = rule.map_or(x, |r| self.value(x, r));
                    self.emit(Op::Output, &[shown]);
                }
                self.emit(Op::Output, &[end])
            }
        };
        self.jump(exit, result)
    }
}

impl Literals {
    pub(super) fn new(p: &mut VerifiedProgram) -> Self {
        Self {
            space: p.intern(" "),
            newline: p.intern("\n"),
            empty: p.intern(""),
        }
    }
}

impl ProtocolUse {
    pub(super) fn apply(
        self,
        e: &mut Builder,
        b: BlockId,
        exit: BlockId,
        literals: Literals,
        loc: Span,
    ) {
        Writer {
            e,
            b,
            loc,
            literals,
        }
        .apply(self.0, exit);
    }
}
