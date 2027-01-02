use super::{Binding, Code, Lower, NodeWithScopeRef, binary, span};
use imre_ir::*;
use ruff_python_ast::{self as ast, Expr, ExprKind as E};

type Clauses<'a> = ast::NodeList<'a, ast::kind::Comprehension>;

#[derive(Clone, Copy)]
enum Produce<'a> {
    Push(Value, &'static str, Expr<'a>),
    Insert(Value, Expr<'a>, Expr<'a>),
    Yield(Expr<'a>),
}

fn compare(op: ast::CmpOp) -> Compare {
    use ast::CmpOp as C;
    match op {
        C::Eq => Compare::Eq,
        C::NotEq => Compare::Ne,
        C::Lt => Compare::Lt,
        C::LtE => Compare::Le,
        C::Gt => Compare::Gt,
        C::GtE => Compare::Ge,
        C::Is => Compare::Is,
        C::IsNot => Compare::IsNot,
        C::In => Compare::In,
        C::NotIn => Compare::NotIn,
    }
}

impl<'ast> Lower<'_, 'ast, '_> {
    /// Feed short-circuit exits directly to the consumer. A false
    /// object in `a and b or c` must not be tested a second time.
    /// Only edges to a value join carry an argument. Its final operand
    /// needs no truth conversion, even if that conversion could raise.
    fn logical(&mut self, e: Expr<'ast>, yes: BlockId, no: BlockId, carry: Option<BlockId>) {
        let at = span(e);
        match e.classify() {
            E::BoolOp(op) => {
                let mut parts = op.values().iter().peekable();
                while let Some(part) = parts.next() {
                    if parts.peek().is_none() {
                        self.logical(part, yes, no, carry);
                        break;
                    }
                    let next = self.ssa.block();
                    if op.op() == ast::BoolOp::And {
                        self.logical(part, next, no, carry);
                    } else {
                        self.logical(part, yes, next, carry);
                    }
                    self.ssa.enter(next);
                }
            }
            E::UnaryOp(u) if carry.is_none() && u.op() == ast::UnaryOp::Not => {
                self.condition(u.operand(), no, yes);
            }
            E::If(choice) if carry.is_none() => {
                let a = self.ssa.block();
                let b = self.ssa.block();
                self.condition(choice.test(), a, b);
                self.ssa.enter(a);
                self.condition(choice.body(), yes, no);
                self.ssa.enter(b);
                self.condition(choice.orelse(), yes, no);
            }
            _ => {
                let value = self.expr(e);
                if yes == no && carry == Some(yes) {
                    self.ssa.jump(yes, &[value], at);
                } else {
                    self.ssa.choose(value, yes, no, carry, at);
                }
            }
        }
    }

    pub(super) fn condition(&mut self, test: Expr<'ast>, yes: BlockId, no: BlockId) {
        self.logical(test, yes, no, None);
    }

    pub(super) fn expr(&mut self, e: Expr<'ast>) -> Value {
        self.expression(e, true)
    }

    pub(super) fn expression(&mut self, e: Expr<'ast>, observed: bool) -> Value {
        let at = span(e);
        match e.classify() {
            E::Name(n) => self.load(n.id(), at),
            E::YieldFrom(node) => {
                if self.scope == ty_python_core::FileScopeId::global() || self.namespace.is_some() {
                    return self.unsupported(at, "yield from outside a function");
                }
                let iterable = self.expr(node.value());
                let cursor = self.ssa.emit(Op::Iter, &[iterable], at);
                self.ssa.delegate(cursor, observed, at)
            }
            E::Yield(node) => {
                if self.scope == ty_python_core::FileScopeId::global() || self.namespace.is_some() {
                    return self.unsupported(at, "yield outside a function");
                }
                let value = match node.value() {
                    Some(x) => self.expr(x),
                    None => self.ssa.emit(Op::None, &[], at),
                };
                self.ssa.suspend(value, at)
            }
            E::Lambda(n) => self.define(super::Code::Lambda(n), at).1,
            E::EllipsisLiteral(_) => self.ssa.emit(Op::Builtin(Builtin::Ellipsis), &[], at),
            E::NoneLiteral(_) => self.ssa.emit(Op::None, &[], at),
            E::BooleanLiteral(b) => self.ssa.emit(Op::Bool(b.value()), &[], at),
            E::FString(f) => self.fstring(f),
            E::BytesLiteral(s) => {
                let value: std::borrow::Cow<'_, [u8]> = s.value().into();
                let id = self.unit.ir.bytes.intern(&value);
                self.ssa.emit(Op::Bytes(id), &[], at)
            }
            E::StringLiteral(s) => {
                let text = self.intern(s.value().to_str());
                self.ssa.emit(Op::Str(text), &[], at)
            }
            E::NumberLiteral(n) => {
                let op = match n.value() {
                    ast::Number::Int(i) => Op::Int(self.intern(&i.to_string())),
                    ast::Number::Float(x) => Op::Float(self.intern(&x.to_string())),
                    ast::Number::Complex { real: 0.0, imag } => {
                        Op::Imaginary(self.intern(&imag.to_string()))
                    }
                    ast::Number::Complex { .. } => {
                        return self.unsupported(at, "non-imaginary numeric token");
                    }
                };
                self.ssa.emit(op, &[], at)
            }
            E::UnaryOp(u) => {
                let op = match u.op() {
                    ast::UnaryOp::UAdd => Unary::Pos,
                    ast::UnaryOp::USub => Unary::Neg,
                    ast::UnaryOp::Invert => Unary::Invert,
                    ast::UnaryOp::Not => Unary::Not,
                };
                let v = self.expr(u.operand());
                self.ssa.emit(Op::Unary(op), &[v], at)
            }
            E::BinOp(b) => {
                let lhs = self.expr(b.left());
                let rhs = self.expr(b.right());
                self.ssa.emit(Op::Binary(binary(b.op())), &[lhs, rhs], at)
            }
            E::Attribute(get) => {
                let base = self.expr(get.value());
                let id = self.intern(get.attr().as_str());
                self.ssa.emit(Op::Get(id), &[base], at)
            }
            E::Slice(slice) => {
                // This operation is intrinsic even when a local shadows slice.
                // The descriptor holds the unconverted operands in Python order.
                let constructor = self.ssa.emit(Op::Builtin(Builtin::Slice), &[], at);
                let [start, stop, step] =
                    [slice.lower(), slice.upper(), slice.step()].map(|part| match part {
                        Some(v) => self.expr(v),
                        None => self.ssa.emit(Op::None, &[], at),
                    });
                self.ssa
                    .emit(Op::Call, &[constructor, start, stop, step], at)
            }
            E::Subscript(get) => {
                let base = self.expr(get.value());
                let index = self.expr(get.slice());
                self.ssa.emit(Op::Index, &[base, index], at)
            }
            E::Call(call) => {
                let mut args = vec![self.expr(call.func())];
                args.extend(call.arguments().args().iter().map(|x| self.expr(x)));
                let mut names = vec![];
                for key in call.arguments().keywords() {
                    let Some(name) = key.arg() else {
                        return self.unsupported(at, "expanded keywords");
                    };
                    names.push(self.intern(name.as_str()));
                    args.push(self.expr(key.value()));
                }
                let op = if names.is_empty() {
                    Op::Call
                } else {
                    let id = Keywords::at(self.unit.ir.keywords.len());
                    self.unit.ir.keywords.push(names);
                    Op::CallNamed(id)
                };
                self.ssa.emit(op, &args, at)
            }
            E::BoolOp(_) => {
                let join = self.ssa.block();
                let out = self.ssa.builder.param(join, at);
                self.logical(e, join, join, Some(join));
                self.ssa.enter(join);
                out
            }
            E::Compare(c) => {
                let mut left = self.expr(c.operands().at(0));
                let mut join = None;
                for (i, op) in c.ops().iter().enumerate() {
                    let right = self.expr(c.operands().at(i + 1));
                    let v = self.ssa.emit(Op::Compare(compare(op)), &[left, right], at);
                    if i + 1 == c.ops().len() {
                        let Some((join, out)) = join else {
                            return v;
                        };
                        self.ssa.jump(join, &[v], at);
                        self.ssa.enter(join);
                        return out;
                    }
                    let &(target, _) = &*join.get_or_insert_with(|| {
                        let target = self.ssa.block();
                        (target, self.ssa.builder.param(target, at))
                    });
                    let next = self.ssa.block();
                    self.ssa.choose(v, next, target, Some(target), at);
                    self.ssa.enter(next);
                    left = right;
                }
                unreachable!("valid comparison has an operator")
            }
            E::If(choice) => {
                let yes = self.ssa.block();
                let no = self.ssa.block();
                let join = self.ssa.block();
                let out = self.ssa.builder.param(join, at);
                self.condition(choice.test(), yes, no);
                for (block, node) in [(yes, choice.body()), (no, choice.orelse())] {
                    self.ssa.enter(block);
                    let value = self.expr(node);
                    self.ssa.jump(join, &[value], at);
                }
                self.ssa.enter(join);
                out
            }
            E::Tuple(tuple) => {
                let args: Vec<_> = tuple.elts().iter().map(|e| self.expr(e)).collect();
                self.ssa.emit(Op::Tuple, &args, at)
            }
            E::ListComp(c) => self.comprehension(
                NodeWithScopeRef::ListComprehension(c),
                c.generators(),
                at,
                |this, first| {
                    let list = if c.generators().get(1).is_none() {
                        this.ssa.emit(Op::ListBuilder, &[first], at)
                    } else {
                        this.ssa.emit(Op::List, &[], at)
                    };
                    (list, Produce::Push(list, "append", c.elt()))
                },
            ),
            E::SetComp(c) => self.comprehension(
                NodeWithScopeRef::SetComprehension(c),
                c.generators(),
                at,
                |this, _| {
                    let set = this.ssa.emit(Op::SetLiteral, &[], at);
                    (set, Produce::Push(set, "add", c.elt()))
                },
            ),
            E::DictComp(c) => {
                let Some(key) = c.key() else {
                    return self.unsupported(at, "unpacking dict comprehension");
                };
                self.comprehension(
                    NodeWithScopeRef::DictComprehension(c),
                    c.generators(),
                    at,
                    |this, _| {
                        let dict = this.ssa.emit(Op::Dict, &[], at);
                        (dict, Produce::Insert(dict, key, c.value()))
                    },
                )
            }
            E::Generator(g) => {
                let first = g.generators().at(0).iter();
                let value = self.expr(first);
                let iter = self.ssa.emit(Op::Iter, &[value], span(first));
                let (_, factory) = self.define(Code::Generator(g), at);
                self.ssa.emit(Op::Call, &[factory, iter], at)
            }
            E::List(list) => {
                let args: Vec<_> = list.elts().iter().map(|e| self.expr(e)).collect();
                self.ssa.emit(Op::List, &args, at)
            }
            E::Set(set) => {
                let args: Vec<_> = set.elts().iter().map(|e| self.expr(e)).collect();
                self.ssa.emit(Op::SetLiteral, &args, at)
            }
            E::Dict(dict) => {
                let mut args = vec![];
                for item in dict.items().iter() {
                    let Some(key) = item.key else {
                        return self.unsupported(at, "dictionary unpacking");
                    };
                    args.push(self.expr(key));
                    args.push(self.expr(item.value));
                }
                self.ssa.emit(Op::Dict, &args, at)
            }
            E::Named(assign) => {
                let v = self.expr(assign.value());
                self.store(assign.target(), v);
                v
            }
            _ => self.unsupported_node(e, "expression"),
        }
    }

    fn fstring(&mut self, f: ast::ExprFString<'ast>) -> Value {
        use ast::{ConversionFlag as C, FStringPartView as P, InterpolatedStringElementKind as E};
        let mut args = Vec::new();
        for part in f.value().iter() {
            match part {
                P::Literal(s) => {
                    let text = self.intern(s.value());
                    args.push(self.ssa.emit(Op::Str(text), &[], span(s)));
                }
                P::FString(inner) => {
                    for element in inner.elements().iter() {
                        match element.classify() {
                            E::Literal(s) => {
                                let text = self.intern(s.value());
                                args.push(self.ssa.emit(Op::Str(text), &[], span(s)));
                            }
                            E::Interpolation(field) => {
                                let at = span(field);
                                if let Some(debug) = field.debug_text() {
                                    let prefix = self.intern(
                                        &[debug.leading(), debug.expression(), debug.trailing()]
                                            .concat(),
                                    );
                                    args.push(self.ssa.emit(Op::Str(prefix), &[], at));
                                }
                                let v = self.expr(field.expression());
                                let spec = field.format_spec();
                                if spec.is_some_and(|s| !s.elements().is_empty()) {
                                    return self.unsupported(at, "nonempty format specifier");
                                }
                                let mode = match field.conversion() {
                                    C::None if field.debug_text().is_some() && spec.is_none() => {
                                        Presentation::Repr
                                    }
                                    C::None => Presentation::Default,
                                    C::Str => Presentation::Str,
                                    C::Ascii => Presentation::Ascii,
                                    C::Repr => Presentation::Repr,
                                };
                                args.push(self.ssa.emit(Op::Format(mode), &[v], at));
                            }
                        }
                    }
                }
            }
        }
        match args.as_slice() {
            [only] => *only,
            [] => {
                let empty = self.intern("");
                self.ssa.emit(Op::Str(empty), &[], span(f))
            }
            _ => self.ssa.emit(Op::JoinText, &args, span(f)),
        }
    }

    fn comprehension(
        &mut self,
        owner: NodeWithScopeRef<'ast>,
        clauses: Clauses<'ast>,
        at: Span,
        create: impl FnOnce(&mut Self, Value) -> (Value, Produce<'ast>),
    ) -> Value {
        if clauses.iter().any(|g| g.is_async()) {
            return self.unsupported(at, "async comprehension");
        }
        // The enclosing frame evaluates the leftmost iterable. The nested
        // clauses skip any class namespace and own their loop bindings.
        let first = clauses.at(0).iter();
        let source = self.expr(first);
        let namespace = self.namespace.take();
        let scope = self.unit.index.node_scope(owner);
        let mut saved = vec![];
        for symbol in self
            .unit
            .index
            .place_table(scope)
            .symbols()
            .filter(|s| s.is_local())
        {
            let key = self.intern(symbol.name().as_str());
            // Qualify the slot instead of restoring an SSA value on just
            // the success path. Unwind edges must see the outer binding.
            let slot = Binding::Scoped(scope, key);
            let old = self.locals.insert(key, slot);
            saved.push((key, old, self.cells.remove(&key)));
            if self
                .unit
                .lexical
                .get(&scope)
                .is_some_and(|l| l.owned.contains(&key))
            {
                // One shared binding per comprehension evaluation. All
                // iterations update that binding, even inside another loop.
                let cell = self.ssa.emit(Op::Cell(key), &[], at);
                self.cells.insert(key, cell);
            } else {
                let missing = self.ssa.emit(Op::Unbound(key), &[], at);
                self.ssa.put(slot, missing);
            }
        }
        // Keep construction and traversal adjacent for the verified
        // dense reservation proof. Neither evaluates the source again.
        let (collection, produce) = create(self, source);
        let iter = self.ssa.emit(Op::Iter, &[source], span(first));
        self.comp_loop(clauses, 0, iter, produce);
        for (key, old, previous) in saved {
            self.cells.remove(&key);
            if let Some(cell) = previous {
                self.cells.insert(key, cell);
            }
            if let Some(slot) = old {
                self.locals.insert(key, slot);
            } else {
                self.locals.remove(&key);
            }
        }
        self.namespace = namespace;
        collection
    }

    pub(super) fn generator_body(&mut self, g: ast::ExprGenerator<'ast>, iter: Value) {
        if matches!(
            g.generators().at(0).iter().classify(),
            E::Call(_) | E::Generator(_)
        ) {
            self.ssa.builder.consume_cursor();
        }
        self.comp_loop(g.generators(), 0, iter, Produce::Yield(g.elt()));
    }

    fn comp_loop(&mut self, clauses: Clauses<'ast>, i: usize, iter: Value, produce: Produce<'ast>) {
        let gen_ = clauses.at(i);
        let at = span(gen_);
        let (header, exhausted) = self.begin_cursor(iter, gen_.target(), at);
        for test in gen_.ifs() {
            let keep = self.ssa.block();
            self.condition(test, keep, header);
            self.ssa.enter(keep);
        }
        if let Some(next) = clauses.get(i + 1) {
            let source = self.expr(next.iter());
            let iter = self.ssa.emit(Op::Iter, &[source], span(next.iter()));
            self.comp_loop(clauses, i + 1, iter, produce);
        } else {
            match produce {
                Produce::Push(collection, method, expr) => {
                    let value = self.expr(expr);
                    let name = self.intern(method);
                    let target = self.ssa.emit(Op::Get(name), &[collection], at);
                    self.ssa.emit(Op::Call, &[target, value], at);
                }
                Produce::Insert(dict, key, value) => {
                    let k = self.expr(key);
                    let v = self.expr(value);
                    self.ssa.emit(Op::SetIndex, &[dict, k, v], at);
                }
                Produce::Yield(expr) => {
                    let value = self.expr(expr);
                    self.ssa.suspend(value, span(expr));
                }
            }
        }
        self.ssa.jump(header, &[], at);
        self.ssa.enter(exhausted);
    }
}
