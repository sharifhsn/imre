//! Convert the native parser's syntax directly to the Python field schema.
//! Only this builder sees raw slots. A parent is published after its children.
use super::{Arena, Kind as K, Layout, Literal, NodeId, Row};
use a::token::{TokenKind, Tokens};
use ruff_python_ast as a;
use ruff_python_parser::{self as parser, ParseOptions};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, Default)]
pub enum Mode {
    #[default]
    Exec,
    Eval,
    Single,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub mode: Mode,
    pub feature_minor: u8,
    pub type_comments: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Exec,
            feature_minor: 14,
            type_comments: false,
        }
    }
}

#[derive(Debug)]
pub struct ParseError {
    pub message: String,
    pub range: TextRange,
    pub indentation: bool,
}

impl ParseError {
    fn at(range: TextRange, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            range,
            indentation: false,
        }
    }
    fn from_parser(error: parser::ParseError) -> Self {
        use parser::ParseErrorType as E;
        let mut result = Self::at(error.range(), error.to_string());
        match error.error {
            E::UnexpectedIndentation => {
                result.indentation = true;
                result.message = "unexpected indent".into();
            }
            E::Lexical(parser::LexicalErrorType::IndentationError) => result.indentation = true,
            // The parser currently reports a missing suite as OtherError.
            E::OtherError(msg) if msg.starts_with("Expected an indented block after ") => {
                result.indentation = true
            }
            E::ExpectedExpression => result.message = "invalid syntax".into(),
            _ => {}
        }
        result
    }
    fn limit() -> Self {
        Self::at(
            TextRange::default(),
            "AST exceeds the 32-bit source or arena range",
        )
    }
}

type Result<T> = std::result::Result<T, ParseError>;

pub fn parse(source: &str, options: Options) -> Result<Arena> {
    let _ = u32::try_from(source.len()).map_err(|_| ParseError::limit())?;
    let mode = match options.mode {
        Mode::Exec | Mode::Single => parser::Mode::Module,
        Mode::Eval => parser::Mode::Expression,
    };
    let version = a::PythonVersion {
        major: 3,
        minor: options.feature_minor,
    };
    let syntax = parser::parse(
        source,
        ParseOptions::from(mode).with_target_version(version),
    )
    .map_err(ParseError::from_parser)?;
    if let Some(error) = syntax.unsupported_syntax_errors().first() {
        return Err(ParseError::at(error.range(), error.to_string()));
    }
    if source.as_bytes().contains(&0) {
        return Err(ParseError::at(
            TextRange::default(),
            "source code string cannot contain null bytes",
        ));
    }
    let mut b = Builder {
        arena: Arena::empty(source),
        source,
        tokens: syntax.tokens(),
        comments: Vec::new(),
        scratch: Vec::new(),
        atoms: [0; K::ALL.len()],
        overflow: false,
    };
    let ignores = if options.type_comments {
        b.collect_types()?
    } else {
        0
    };
    let range = syntax.syntax().range();
    let root = match syntax.syntax().classify() {
        a::ModKind::Module(module) => {
            let body = b.suite(module.body())?;
            if matches!(options.mode, Mode::Single) {
                if module.body().is_empty()
                    || module.body().iter().zip(module.body().iter().skip(1)).any(
                        |(left, right)| {
                            let gap = &source[left.end().to_usize()..right.start().to_usize()];
                            gap.contains(['\r', '\n'])
                        },
                    )
                {
                    return Err(ParseError::at(range, "expected one input statement"));
                }
                b.record(K::Interactive, range, &[body])?
            } else {
                b.record(K::Module, range, &[body, ignores])?
            }
        }
        a::ModKind::Expression(expr) => {
            let body = b.expr(expr.body())?;
            b.record(K::Expression, range, &[body])?
        }
    };
    if let Some(c) = b.comments.iter().find(|c| !c.used) {
        return Err(ParseError::at(c.span, "invalid type comment"));
    }
    if b.overflow {
        return Err(ParseError::limit());
    }
    b.arena.root = NodeId(NonZeroU32::new(root).ok_or_else(ParseError::limit)?);
    Ok(b.arena)
}

struct Builder<'s> {
    arena: Arena,
    source: &'s str,
    tokens: &'s Tokens,
    comments: Vec<TypeComment<'s>>,
    scratch: Vec<u32>,
    atoms: [u32; K::ALL.len()],
    overflow: bool,
}

// Evaluate nested fields first, before borrowing the builder for the parent.
macro_rules! node {
    ($b:expr, $kind:expr, $range:expr $(, $field:expr)* $(,)?) => {{
        let fields = [$($field),*];
        $b.record($kind, $range, &fields)
    }};
}

macro_rules! atom {
    ($b:expr, $v:expr, $ty:ident, $($kind:ident),+) => {
        $b.singleton(match $v { $(a::$ty::$kind => K::$kind,)+ })
    }
}

impl Builder<'_> {
    fn index(&mut self, n: usize) -> u32 {
        u32::try_from(n).unwrap_or_else(|_| {
            self.overflow = true;
            0
        })
    }

    fn text(&mut self, value: &str) -> u32 {
        self.arena.strings.push_str(value);
        let end = self.index(self.arena.strings.len());
        let id = self.index(self.arena.ends.len());
        self.arena.ends.push(end);
        id
    }

    fn identifier(&mut self, value: Option<a::Identifier<'_>>) -> u32 {
        value.map_or(0, |s| self.text(s.as_str()))
    }

    fn literal(&mut self, value: Literal) -> u32 {
        let id = self.index(self.arena.literals.len());
        self.arena.literals.push(value);
        id
    }

    fn record(&mut self, kind: K, range: TextRange, values: &[u32]) -> Result<u32> {
        if self.overflow {
            return Err(ParseError::limit());
        }
        let fields = kind.schema().fields;
        assert_eq!(fields.len(), values.len(), "wrong arity for {kind:?}");
        let id = u32::try_from(self.arena.rows.len() + 1).map_err(|_| ParseError::limit())?;
        // Check the layout in debug builds. No user-supplied ID can enter
        // this API. The public view() boundary checks IDs in every build.
        debug_assert!(
            fields.iter().zip(values).all(|(field, &v)| {
                let child = |word: u32, base: K| {
                    word == 0 || (word < id && self.arena.rows[word as usize - 1].kind.is_a(base))
                };
                match field.layout {
                    Layout::Node(base) => child(v, base),
                    Layout::Nodes(base) | Layout::NullableNodes(base) => {
                        self.arena.sequence(v, false).words.iter().all(|&x| {
                            (x != 0 || matches!(field.layout, Layout::NullableNodes(_)))
                                && child(x, base)
                        })
                    }
                    Layout::Text => (v as usize) < self.arena.ends.len(),
                    Layout::Constant => (v as usize) < self.arena.literals.len(),
                    Layout::Integer | Layout::Texts => true,
                }
            }),
            "invalid field in {kind:?}"
        );
        let mut words = [0; 3];
        if values.len() <= words.len() {
            words[..values.len()].copy_from_slice(values);
        } else {
            words[0] = self.index(self.arena.extra.len());
            self.arena.extra.extend_from_slice(values);
        }
        self.arena.rows.push(Row { words, kind });
        self.arena.ranges.push(range);
        Ok(id)
    }

    fn singleton(&mut self, kind: K) -> Result<u32> {
        let prior = self.atoms[kind as usize];
        if prior != 0 {
            return Ok(prior);
        }
        let id = self.record(kind, TextRange::default(), &[])?;
        self.atoms[kind as usize] = id;
        Ok(id)
    }

    fn list(&mut self, items: &[u32]) -> u32 {
        if items.is_empty() {
            return 0;
        }
        let len = self.index(items.len());
        self.arena.extra.push(len);
        let id = self.index(self.arena.extra.len());
        self.arena.extra.extend_from_slice(items);
        id
    }

    // Nested lists reuse a stack of pending child IDs. No temporary vector
    // per call, parameter list or statement suite.
    fn many<T>(
        &mut self,
        items: impl IntoIterator<Item = T>,
        mut visit: impl FnMut(&mut Self, T) -> Result<u32>,
    ) -> Result<u32> {
        let start = self.scratch.len();
        for item in items {
            let id = visit(self, item)?;
            self.scratch.push(id);
        }
        Ok(self.finish_list(start))
    }

    fn finish_list(&mut self, start: usize) -> u32 {
        if start == self.scratch.len() {
            return 0;
        }
        let len = self.index(self.scratch.len() - start);
        self.arena.extra.push(len);
        let id = self.index(self.arena.extra.len());
        self.arena.extra.extend_from_slice(&self.scratch[start..]);
        self.scratch.truncate(start);
        id
    }

    fn opt(&mut self, v: Option<a::Expr<'_>>) -> Result<u32> {
        v.map_or(Ok(0), |expr| self.expr(expr))
    }

    fn exprs(&mut self, items: a::NodeList<'_, a::kind::Expr>) -> Result<u32> {
        self.many(items, Self::expr)
    }
    fn suite(&mut self, items: a::Suite<'_>) -> Result<u32> {
        self.many(items, Self::stmt)
    }
    fn names(&mut self, items: a::NodeList<'_, a::kind::Identifier>) -> Result<u32> {
        self.many(items, |b, n| Ok(b.text(n.as_str())))
    }
    fn ctx(&mut self, ctx: a::ExprContext) -> Result<u32> {
        self.singleton(match ctx {
            a::ExprContext::Load => K::Load,
            a::ExprContext::Store => K::Store,
            a::ExprContext::Del => K::Del,
            a::ExprContext::Invalid => {
                return Err(ParseError::at(
                    TextRange::default(),
                    "invalid expression context",
                ));
            }
        })
    }
    fn operator(&mut self, op: a::Operator) -> Result<u32> {
        atom!(
            self, op, Operator, Add, Sub, Mult, MatMult, Div, Mod, Pow, LShift, RShift, BitOr,
            BitXor, BitAnd, FloorDiv
        )
    }
    fn constant(&mut self, range: TextRange, value: Literal, kind: u32) -> Result<u32> {
        node!(self, K::Constant, range, self.literal(value), kind)
    }
    fn generators(&mut self, gens: a::NodeList<'_, a::kind::Comprehension>) -> Result<u32> {
        self.many(gens, |b, g| {
            node!(
                b,
                K::PythonComprehension,
                g.range(),
                b.expr(g.target())?,
                b.expr(g.iter())?,
                b.exprs(g.ifs())?,
                u32::from(g.is_async())
            )
        })
    }
    fn keywords(&mut self, args: a::Arguments<'_>) -> Result<u32> {
        self.many(args.keywords(), |b, k| {
            node!(
                b,
                K::PythonKeyword,
                k.range(),
                b.identifier(k.arg()),
                b.expr(k.value())?
            )
        })
    }

    fn expr(&mut self, item: a::Expr<'_>) -> Result<u32> {
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.expr_inner(item))
    }
    fn expr_inner(&mut self, item: a::Expr<'_>) -> Result<u32> {
        use a::ExprKind as E;
        let r = item.range();
        match item.classify() {
            E::BoolOp(n) => node!(
                self,
                K::BoolOp,
                r,
                atom!(self, n.op(), BoolOp, And, Or)?,
                self.exprs(n.values())?
            ),
            E::Named(n) => node!(
                self,
                K::NamedExpr,
                r,
                self.expr(n.target())?,
                self.expr(n.value())?
            ),
            E::BinOp(n) => node!(
                self,
                K::BinOp,
                r,
                self.expr(n.left())?,
                self.operator(n.op())?,
                self.expr(n.right())?
            ),
            E::UnaryOp(n) => node!(
                self,
                K::UnaryOp,
                r,
                atom!(self, n.op(), UnaryOp, Invert, Not, UAdd, USub)?,
                self.expr(n.operand())?
            ),
            E::Lambda(n) => node!(
                self,
                K::Lambda,
                r,
                self.params(n.parameters())?,
                self.expr(n.body())?
            ),
            E::If(n) => node!(
                self,
                K::IfExp,
                r,
                self.expr(n.test())?,
                self.expr(n.body())?,
                self.expr(n.orelse())?
            ),
            E::Dict(n) => node!(
                self,
                K::Dict,
                r,
                self.many(n.items(), |b, p| b.opt(p.key))?,
                self.many(n.items(), |b, p| b.expr(p.value))?
            ),
            E::Set(n) => node!(self, K::Set, r, self.exprs(n.elts())?),
            E::ListComp(n) => node!(
                self,
                K::ListComp,
                r,
                self.expr(n.elt())?,
                self.generators(n.generators())?
            ),
            E::SetComp(n) => node!(
                self,
                K::SetComp,
                r,
                self.expr(n.elt())?,
                self.generators(n.generators())?
            ),
            E::DictComp(n) => node!(
                self,
                K::DictComp,
                r,
                self.opt(n.key())?,
                self.expr(n.value())?,
                self.generators(n.generators())?
            ),
            E::Generator(n) => node!(
                self,
                K::GeneratorExp,
                r,
                self.expr(n.elt())?,
                self.generators(n.generators())?
            ),
            E::Await(n) => node!(self, K::Await, r, self.expr(n.value())?),
            E::Yield(n) => node!(self, K::Yield, r, self.opt(n.value())?),
            E::YieldFrom(n) => node!(self, K::YieldFrom, r, self.expr(n.value())?),
            E::Compare(n) => node!(
                self,
                K::Compare,
                r,
                self.expr(n.first_operand())?,
                self.many(n.ops().iter(), |b, op| atom!(
                    b, op, CmpOp, Eq, NotEq, Lt, LtE, Gt, GtE, Is, IsNot, In, NotIn
                ))?,
                self.exprs(n.comparators())?
            ),
            E::Call(n) => node!(
                self,
                K::Call,
                r,
                self.expr(n.func())?,
                self.arguments(n.arguments())?,
                self.keywords(n.arguments())?
            ),
            E::FString(n) => self.fstring(n),
            E::TString(n) => self.tstring(n),
            E::StringLiteral(n) => {
                let kind = if self.source.as_bytes()[r.start().to_usize()] == b'u' {
                    self.text("u")
                } else {
                    0
                };
                self.constant(r, Literal::Text(n.value().to_str().into()), kind)
            }
            E::BytesLiteral(n) => self.constant(r, Literal::Bytes(n.value().bytes().collect()), 0),
            E::NumberLiteral(n) => self.constant(
                r,
                match n.value() {
                    a::Number::Int(i) => {
                        if let Some(small) = i.as_u64() {
                            Literal::Integer(small)
                        } else {
                            let big = crate::numbers::parse_integer_literal(&i.to_string())
                                .ok_or_else(|| ParseError::at(r, "invalid integer literal"))?;
                            Literal::BigInteger(Box::new(big))
                        }
                    }
                    a::Number::Float(f) => Literal::Float(f),
                    a::Number::Complex { imag, .. } => Literal::Imaginary(imag),
                },
                0,
            ),
            E::BooleanLiteral(n) => self.constant(r, Literal::Boolean(n.value()), 0),
            E::NoneLiteral(_) => self.constant(r, Literal::None, 0),
            E::EllipsisLiteral(_) => self.constant(r, Literal::Ellipsis, 0),
            E::Attribute(n) => node!(
                self,
                K::Attribute,
                r,
                self.expr(n.value())?,
                self.text(n.attr().as_str()),
                self.ctx(n.ctx())?
            ),
            E::Subscript(n) => node!(
                self,
                K::Subscript,
                r,
                self.expr(n.value())?,
                self.expr(n.slice())?,
                self.ctx(n.ctx())?
            ),
            E::Starred(n) => node!(
                self,
                K::Starred,
                r,
                self.expr(n.value())?,
                self.ctx(n.ctx())?
            ),
            E::Name(n) => node!(self, K::Name, r, self.text(n.id()), self.ctx(n.ctx())?),
            E::List(n) => node!(self, K::List, r, self.exprs(n.elts())?, self.ctx(n.ctx())?),
            E::Tuple(n) => node!(self, K::Tuple, r, self.exprs(n.elts())?, self.ctx(n.ctx())?),
            E::Slice(n) => node!(
                self,
                K::Slice,
                r,
                self.opt(n.lower())?,
                self.opt(n.upper())?,
                self.opt(n.step())?
            ),
            E::IpyEscapeCommand(_) => Err(ParseError::at(r, "expected a Python expression")),
        }
    }
}
impl Builder<'_> {
    fn arg(&mut self, p: a::Parameter<'_>) -> Result<u32> {
        node!(
            self,
            K::PythonArg,
            TextRange::new(p.name().start(), p.range_without_default(self.tokens).end()),
            self.text(p.name().as_str()),
            self.opt(p.annotation())?,
            self.comment(p.end(), true, false).map_or(0, |v| v.0)
        )
    }

    fn params(&mut self, params: Option<a::Parameters<'_>>) -> Result<u32> {
        let Some(p) = params else {
            return self.record(K::PythonArguments, TextRange::default(), &[0; 7]);
        };
        node!(
            self,
            K::PythonArguments,
            p.range(),
            self.many(
                p.iter_positionals().filter(|v| v.is_positional_only()),
                Self::arg
            )?,
            self.many(p.iter_positional_or_keyword(), Self::arg)?,
            p.first_vararg().map_or(Ok(0), |v| self.arg(v))?,
            self.many(p.iter_keyword_only(), Self::arg)?,
            self.many(p.iter_keyword_only(), |b, v| b.opt(v.default()))?,
            p.last_kwarg().map_or(Ok(0), |v| self.arg(v))?,
            self.many(p.iter_positionals().filter_map(|v| v.default()), Self::expr)?
        )
    }

    fn generics(&mut self, params: Option<a::TypeParams<'_>>) -> Result<u32> {
        let Some(p) = params else { return Ok(0) };
        self.many(p, |b, t| match t.kind() {
            a::TypeParamKind::TypeVar => node!(
                b,
                K::TypeVar,
                t.range(),
                b.text(t.name().as_str()),
                b.opt(t.bound())?,
                b.opt(t.default())?
            ),
            a::TypeParamKind::TypeVarTuple => node!(
                b,
                K::TypeVarTuple,
                t.range(),
                b.text(t.name().as_str()),
                b.opt(t.default())?
            ),
            a::TypeParamKind::ParamSpec => node!(
                b,
                K::ParamSpec,
                t.range(),
                b.text(t.name().as_str()),
                b.opt(t.default())?
            ),
        })
    }

    fn aliases(&mut self, items: a::NodeList<'_, a::kind::Alias>) -> Result<u32> {
        self.many(items, |b, t| {
            node!(
                b,
                K::PythonAlias,
                t.range(),
                b.text(t.name().as_str()),
                b.identifier(t.asname())
            )
        })
    }

    fn decorators(&mut self, items: a::NodeList<'_, a::kind::Decorator>) -> Result<u32> {
        self.many(items, |b, v| b.expr(v.expression()))
    }

    fn stmt(&mut self, item: a::Stmt<'_>) -> Result<u32> {
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.stmt_inner(item))
    }
    fn stmt_inner(&mut self, item: a::Stmt<'_>) -> Result<u32> {
        use a::StmtKind as S;
        let r = item.range();
        match item.classify() {
            S::FunctionDef(s) => {
                let r = self.definition(r, s.decorator_list());
                let kind = if s.is_async() {
                    K::AsyncFunctionDef
                } else {
                    K::FunctionDef
                };
                node!(
                    self,
                    kind,
                    r,
                    self.text(s.name().as_str()),
                    self.params(Some(s.parameters()))?,
                    self.suite(s.body())?,
                    self.decorators(s.decorator_list())?,
                    self.opt(s.returns())?,
                    self.header_comment(s.body(), true),
                    self.generics(s.type_params())?
                )
            }
            S::ClassDef(s) => {
                let r = self.definition(r, s.decorator_list());
                let (bases, kw) = if let Some(args) = s.arguments() {
                    (self.arguments(args)?, self.keywords(args)?)
                } else {
                    (0, 0)
                };
                node!(
                    self,
                    K::ClassDef,
                    r,
                    self.text(s.name().as_str()),
                    bases,
                    kw,
                    self.suite(s.body())?,
                    self.decorators(s.decorator_list())?,
                    self.generics(s.type_params())?
                )
            }
            S::Return(s) => node!(self, K::Return, r, self.opt(s.value())?),
            S::Delete(s) => node!(self, K::Delete, r, self.exprs(s.targets())?),
            S::TypeAlias(s) => node!(
                self,
                K::TypeAlias,
                r,
                self.expr(s.name())?,
                self.generics(s.type_params())?,
                self.expr(s.value())?
            ),
            S::Assign(s) => {
                let (comment, end) = self.comment(r.end(), false, false).unwrap_or((0, r.end()));
                node!(
                    self,
                    K::Assign,
                    TextRange::new(r.start(), end),
                    self.exprs(s.targets())?,
                    self.expr(s.value())?,
                    comment
                )
            }
            S::AugAssign(s) => node!(
                self,
                K::AugAssign,
                r,
                self.expr(s.target())?,
                self.operator(s.op())?,
                self.expr(s.value())?
            ),
            S::AnnAssign(s) => node!(
                self,
                K::AnnAssign,
                r,
                self.expr(s.target())?,
                self.expr(s.annotation())?,
                self.opt(s.value())?,
                s.simple() as u32
            ),
            S::For(s) => {
                let kind = if s.is_async() { K::AsyncFor } else { K::For };
                node!(
                    self,
                    kind,
                    r,
                    self.expr(s.target())?,
                    self.expr(s.iter())?,
                    self.suite(s.body())?,
                    self.suite(s.orelse())?,
                    self.header_comment(s.body(), false)
                )
            }
            S::While(s) => node!(
                self,
                K::While,
                r,
                self.expr(s.test())?,
                self.suite(s.body())?,
                self.suite(s.orelse())?
            ),
            S::If(s) => {
                let mut tail = 0;
                for clause in s.elif_else_clauses().iter().rev() {
                    let body = self.suite(clause.body())?;
                    tail = if let Some(test) = clause.test() {
                        let span = TextRange::new(clause.start(), r.end());
                        let nested = node!(self, K::If, span, self.expr(test)?, body, tail)?;
                        self.list(&[nested])
                    } else {
                        body
                    };
                }
                node!(
                    self,
                    K::If,
                    r,
                    self.expr(s.test())?,
                    self.suite(s.body())?,
                    tail
                )
            }
            S::With(s) => {
                let kind = if s.is_async() { K::AsyncWith } else { K::With };
                let items = self.many(s.items(), |b, it| {
                    node!(
                        b,
                        K::PythonWithitem,
                        it.range(),
                        b.expr(it.context_expr())?,
                        b.opt(it.optional_vars())?
                    )
                })?;
                node!(
                    self,
                    kind,
                    r,
                    items,
                    self.suite(s.body())?,
                    self.header_comment(s.body(), false)
                )
            }
            S::Match(s) => node!(
                self,
                K::Match,
                r,
                self.expr(s.subject())?,
                self.many(s.cases(), |b, c| node!(
                    b,
                    K::PythonMatchCase,
                    c.range(),
                    b.pattern(c.pattern())?,
                    b.opt(c.guard())?,
                    b.suite(c.body())?
                ))?
            ),
            S::Raise(s) => node!(self, K::Raise, r, self.opt(s.exc())?, self.opt(s.cause())?),
            S::Try(s) => {
                let kind = if s.handlers().first().is_some_and(a::ExceptHandler::is_star) {
                    K::TryStar
                } else {
                    K::Try
                };
                let handlers = self.many(s.handlers(), |b, h| {
                    node!(
                        b,
                        K::ExceptHandler,
                        h.range(),
                        b.opt(h.type_())?,
                        b.identifier(h.name()),
                        b.suite(h.body())?
                    )
                })?;
                node!(
                    self,
                    kind,
                    r,
                    self.suite(s.body())?,
                    handlers,
                    self.suite(s.orelse())?,
                    self.suite(s.finalbody())?
                )
            }
            S::Assert(s) => node!(self, K::Assert, r, self.expr(s.test())?, self.opt(s.msg())?),
            S::Import(s) if !s.is_lazy() => node!(self, K::Import, r, self.aliases(s.names())?),
            S::ImportFrom(s) if !s.is_lazy() => node!(
                self,
                K::ImportFrom,
                r,
                self.identifier(s.module()),
                self.aliases(s.names())?,
                s.level()
            ),
            S::Global(s) => node!(self, K::Global, r, self.names(s.names())?),
            S::Nonlocal(s) => node!(self, K::Nonlocal, r, self.names(s.names())?),
            S::Expr(s) => node!(self, K::Expr, r, self.expr(s.value())?),
            S::Pass(_) => node!(self, K::Pass, r),
            S::Break(_) => node!(self, K::Break, r),
            S::Continue(_) => node!(self, K::Continue, r),
            S::Import(_) | S::ImportFrom(_) | S::IpyEscapeCommand(_) => {
                Err(ParseError::at(r, "invalid syntax"))
            }
        }
    }

    fn pattern(&mut self, item: a::Pattern<'_>) -> Result<u32> {
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.pattern_inner(item))
    }
    fn pattern_inner(&mut self, item: a::Pattern<'_>) -> Result<u32> {
        use a::PatternKind as P;
        let r = item.range();
        match item.classify() {
            P::MatchValue(p) => node!(self, K::MatchValue, r, self.expr(p.value())?),
            P::MatchSingleton(p) => {
                let value = match p.value() {
                    a::Singleton::None => Literal::None,
                    a::Singleton::True => Literal::Boolean(true),
                    a::Singleton::False => Literal::Boolean(false),
                };
                node!(self, K::MatchSingleton, r, self.literal(value))
            }
            P::MatchSequence(p) => node!(
                self,
                K::MatchSequence,
                r,
                self.many(p.patterns(), Self::pattern)?
            ),
            P::MatchMapping(p) => node!(
                self,
                K::MatchMapping,
                r,
                self.many(p.key_pattern_pairs().map(|(key, _)| key), Self::expr)?,
                self.many(
                    p.key_pattern_pairs().map(|(_, pattern)| pattern),
                    Self::pattern
                )?,
                self.identifier(p.rest())
            ),
            P::MatchClass(p) => {
                let args = p.arguments();
                let keywords = args.items().iter().filter_map(|item| match item {
                    a::PatternOrKeyword::Keyword(kw) => Some(kw),
                    a::PatternOrKeyword::Pattern(_) => None,
                });
                node!(
                    self,
                    K::MatchClass,
                    r,
                    self.expr(p.cls())?,
                    self.many(args.iter_positionals(), Self::pattern)?,
                    self.many(keywords.clone(), |b, kw| Ok(b.text(kw.attr().as_str())))?,
                    self.many(keywords, |b, kw| b.pattern(kw.pattern()))?
                )
            }
            P::MatchStar(p) => node!(self, K::MatchStar, r, self.identifier(p.name())),
            P::MatchAs(p) => node!(
                self,
                K::MatchAs,
                r,
                p.pattern().map_or(Ok(0), |v| self.pattern(v))?,
                self.identifier(p.name())
            ),
            P::MatchOr(p) => node!(self, K::MatchOr, r, self.many(p.patterns(), Self::pattern)?),
        }
    }
}

// Python coalesces adjacent literal pieces across quote boundaries and
// includes debug text in the preceding constant.
#[derive(Default)]
struct Pieces {
    text: String,
    range: Option<TextRange>,
}

impl Pieces {
    fn append(&mut self, s: &str, span: TextRange) {
        if s.is_empty() {
            return;
        }
        self.text.push_str(s);
        self.range = Some(self.range.map_or(span, |old| old.cover(span)));
    }
    fn flush(&mut self, b: &mut Builder<'_>) -> Result<()> {
        if let Some(span) = self.range.take() {
            let value = Literal::Text(std::mem::take(&mut self.text).into_boxed_str());
            let id = b.constant(span, value, 0)?;
            b.scratch.push(id);
        }
        Ok(())
    }
}

impl Builder<'_> {
    fn fstring(&mut self, v: a::ExprFString<'_>) -> Result<u32> {
        let start = self.scratch.len();
        let mut pieces = Pieces::default();
        for part in v.value().iter() {
            match part {
                a::FStringPartView::Literal(s) => pieces.append(s.value(), s.range()),
                a::FStringPartView::FString(s) => {
                    self.elements(s.elements(), &mut pieces, false)?
                }
            }
        }
        pieces.flush(self)?;
        node!(self, K::JoinedStr, v.range(), self.finish_list(start))
    }

    fn tstring(&mut self, v: a::ExprTString<'_>) -> Result<u32> {
        let start = self.scratch.len();
        let mut pieces = Pieces::default();
        for part in v.value().iter() {
            self.elements(part.elements(), &mut pieces, true)?;
        }
        pieces.flush(self)?;
        node!(self, K::TemplateStr, v.range(), self.finish_list(start))
    }

    fn elements(
        &mut self,
        elements: a::InterpolatedStringElements<'_>,
        pieces: &mut Pieces,
        template: bool,
    ) -> Result<()> {
        use a::InterpolatedStringElementKind as E;

        for element in elements.iter() {
            match element.classify() {
                E::Literal(lit) => pieces.append(lit.value(), lit.range()),
                E::Interpolation(v) => {
                    let start = v.start() + TextSize::new(1);
                    if let Some(debug) = v.debug_text() {
                        let mut at = start;
                        for text in [debug.leading(), debug.expression(), debug.trailing()] {
                            let span = TextRange::at(at, TextSize::of(text));
                            pieces.append(text, span);
                            at = span.end();
                        }
                    }
                    pieces.flush(self)?;
                    let value = self.expr(v.expression())?;
                    let mut end = v.end() - TextSize::new(1);
                    let spec = if let Some(spec) = v.format_spec() {
                        let base = self.scratch.len();
                        let mut nested = Pieces::default();
                        self.elements(spec.elements(), &mut nested, false)?;
                        nested.flush(self)?;
                        // Ruff starts the format range after ':'. Python
                        // includes the colon, even in a zero-width spec.
                        let colon = self.source[v.expression().end().to_usize()..end.to_usize()]
                            .find(':')
                            .map_or(spec.start(), |offset| {
                                v.expression().end() + TextSize::new(offset as u32)
                            });
                        let r = TextRange::new(colon, end);
                        end = colon;
                        node!(self, K::JoinedStr, r, self.finish_list(base))?
                    } else {
                        0
                    };
                    let conversion = if v.debug_text().is_some()
                        && spec == 0
                        && v.conversion() == a::ConversionFlag::None
                    {
                        b'r' as u32
                    } else {
                        v.conversion() as i8 as u32
                    };
                    let id = if template {
                        let source = &self.source[start.to_usize()..end.to_usize()];
                        let suffix = &self.source[v.expression().end().to_usize()..end.to_usize()];
                        let text = if let Some(pos) = suffix.find(['!', '=']) {
                            &source[..source.len() - suffix.len() + pos]
                        } else {
                            source
                        };
                        let literal = self.literal(Literal::Text(text.trim_end().into()));
                        node!(
                            self,
                            K::Interpolation,
                            v.range(),
                            value,
                            literal,
                            conversion,
                            spec
                        )?
                    } else {
                        node!(self, K::FormattedValue, v.range(), value, conversion, spec)?
                    };
                    self.scratch.push(id);
                }
            }
        }
        Ok(())
    }
}

// Collect only real comment tokens, so a directive in a string is inert.
// The ordinary parse path never allocates this table.
struct TypeComment<'s> {
    span: TextRange,
    text: &'s str,
    used: bool,
}

impl<'s> Builder<'s> {
    fn collect_types(&mut self) -> Result<u32> {
        let start = self.scratch.len();
        for tok in self
            .tokens
            .iter()
            .filter(|t| t.kind() == TokenKind::Comment)
        {
            let raw = &self.source[tok.start().to_usize() + 1..tok.end().to_usize()];
            let Some(text) = raw.trim_start_matches([' ', '\t']).strip_prefix("type:") else {
                continue;
            };
            let text = text.trim_start_matches([' ', '\t']);
            if let Some(tag) = text.strip_prefix("ignore").filter(|tag| {
                !tag.chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || !ch.is_ascii())
            }) {
                let line = self.arena.position(tok.start().to_u32()).line;
                // CPython consumes the newline with a comment-only
                // directive, including the implied newline at EOF.
                let offset = self.arena.lines[line as usize - 1] as usize;
                let prefix = &self.source[offset..tok.start().to_usize()];
                let value = if prefix.trim().is_empty() {
                    self.text(&format!("{tag}\n"))
                } else {
                    self.text(tag)
                };
                let node = node!(self, K::TypeIgnore, tok.range(), line, value)?;
                self.scratch.push(node);
            } else {
                self.comments.push(TypeComment {
                    span: tok.range(),
                    text,
                    used: false,
                });
            }
        }
        Ok(self.finish_list(start))
    }

    fn comment(
        &mut self,
        after: TextSize,
        comma: bool,
        multiline: bool,
    ) -> Option<(u32, TextSize)> {
        let index = self.comments.partition_point(|c| c.span.start() < after);
        let c = self.comments.get_mut(index)?;
        if c.used {
            return None;
        }
        let gap = &self.source[after.to_usize()..c.span.start().to_usize()];
        let gap = gap.trim_start_matches([' ', '\t', '\x0c']);
        let gap = if comma {
            gap.strip_prefix(',').unwrap_or(gap)
        } else {
            gap
        };
        if !gap.trim_matches([' ', '\t', '\x0c']).is_empty()
            && !(multiline && gap.trim().is_empty())
        {
            return None;
        }
        c.used = true;
        let (text, end) = (c.text, c.span.end());
        Some((self.text(text), end))
    }

    fn header_comment(&mut self, body: a::Suite<'_>, multiline: bool) -> u32 {
        if self.comments.is_empty() {
            return 0;
        }
        let Some(first) = body.first() else { return 0 };
        let Some(colon) = self
            .tokens
            .before(first.start())
            .iter()
            .rev()
            .find(|t| t.kind() == TokenKind::Colon)
        else {
            return 0;
        };
        self.comment(colon.end(), false, multiline)
            .map_or(0, |v| v.0)
    }

    fn definition(
        &self,
        range: TextRange,
        decorators: a::NodeList<'_, a::kind::Decorator>,
    ) -> TextRange {
        let Some(last) = decorators.last() else {
            return range;
        };
        self.tokens
            .after(last.end())
            .iter()
            .take_while(|t| t.start() < range.end())
            .find(|t| {
                matches!(
                    t.kind(),
                    TokenKind::Async | TokenKind::Class | TokenKind::Def
                )
            })
            .map_or(range, |t| TextRange::new(t.start(), range.end()))
    }

    fn arguments(&mut self, args: a::Arguments<'_>) -> Result<u32> {
        if args.args().len() == 1
            && let Some(a::ExprKind::Generator(g)) = args.args().first().map(a::Expr::classify)
            && !g.parenthesized()
        {
            // The generator borrows the enclosing call's parentheses.
            let gen_id = node!(
                self,
                K::GeneratorExp,
                args.range(),
                self.expr(g.elt())?,
                self.generators(g.generators())?
            )?;
            return Ok(self.list(&[gen_id]));
        }
        self.exprs(args.args())
    }
}
