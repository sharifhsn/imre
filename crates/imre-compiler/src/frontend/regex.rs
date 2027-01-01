//! Sealed literal patterns are validated while checking the source, including dead code.

use super::*;
use imre_regex::flags::{
    ASCII as ASCII_FLAG, DOTALL as DOTALL_FLAG, IGNORECASE as IGNORECASE_FLAG,
    MULTILINE as MULTILINE_FLAG, UNICODE as UNICODE_FLAG, VERBOSE as VERBOSE_FLAG,
};
use ruff_python_ast::UnaryOp;

/// A fixed spelling and an escaped runtime needle have the same semantics
/// when their only operators are the two outer character assertions.
/// Leave every other regex construct to the ordinary parser.
fn asserted_literal(pattern: &str) -> Option<(imre_regex::LiteralEdges, Expr)> {
    let (left, rest) = if pattern.starts_with("(?<") {
        pattern.split_at(pattern.find(')')? + 1)
    } else {
        ("", pattern)
    };
    let (body, right) = rest.rfind("(?").map_or((rest, ""), |at| rest.split_at(at));
    if left.is_empty() && right.is_empty() {
        return None;
    }
    let edges = imre_regex::LiteralEdges::parse(left, right)?;
    let mut needle = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Backreferences, character classes, escapes and anchors
            // require full parsing. Escaped punctuation is literal.
            let escaped = chars.next()?;
            if !escaped.is_ascii_punctuation() && escaped != ' ' {
                return None;
            }
            needle.push(escaped);
        } else if ".^$[]()|*+?{}".contains(c) {
            return None;
        } else {
            needle.push(c);
        }
    }
    Some((edges, unpacking::string(needle)))
}

/// Accept only a resolved re.escape field and fixed, recognized edge
/// assertions. An unrelated function named escape or an arbitrary pattern
/// expression never becomes a literal search.
fn escaped_literal(pattern: &Expr) -> Option<(imre_regex::LiteralEdges, Expr)> {
    fn split<'a>(part: &'a Expr, pieces: &mut Vec<&'a Expr>) -> Option<()> {
        if part.ty != Type::Str {
            return None;
        }
        match &part.kind {
            ExprKind::Binary(Binary::Add, left, right, ..) => {
                split(left, pieces)?;
                split(right, pieces)?;
            }
            ExprKind::Builtin(Builtin::FormatJoin, values) => {
                for value in values {
                    split(value, pieces)?;
                }
            }
            ExprKind::Builtin(Builtin::FormatField(spec), args)
                if args.len() == 1 && spec.repr_methods.is_empty() && spec.origin.is_none() =>
            {
                split(&args[0], pieces)?;
            }
            _ => pieces.push(part),
        }
        Some(())
    }
    let mut pieces = Vec::new();
    split(pattern, &mut pieces)?;
    let mut parts = pieces.as_slice();
    let left = if let [
        Expr {
            kind: ExprKind::Str(s),
            ..
        },
        rest @ ..,
    ] = parts
    {
        parts = rest;
        s.as_str()
    } else {
        ""
    };
    let right = if let [
        rest @ ..,
        Expr {
            kind: ExprKind::Str(s),
            ..
        },
    ] = parts
    {
        parts = rest;
        s.as_str()
    } else {
        ""
    };
    let [
        Expr {
            kind: ExprKind::Builtin(Builtin::RegexEscape, arguments),
            ..
        },
    ] = parts
    else {
        return None;
    };
    Some((
        imre_regex::LiteralEdges::parse(left, right)?,
        arguments[0].clone(),
    ))
}

#[derive(Clone)]
pub(super) struct CaptureLayout(pub(super) std::sync::Arc<crate::fixed_regex::FixedPattern>);

impl std::ops::Deref for CaptureLayout {
    type Target = [crate::fixed_regex::Capture];
    fn deref(&self) -> &Self::Target {
        &self.0.groups
    }
}

impl Checker<'_> {
    /// A successful search with an unchanged local has the fixed pattern's
    /// group layout throughout this arm, including any nested control flow.
    pub(super) fn regex_guard(
        &self,
        condition: &Expr,
        body: ast::Suite<'_>,
    ) -> Option<(usize, CaptureLayout)> {
        let ExprKind::Builtin(Builtin::Bool, args) = &condition.kind else {
            return None;
        };
        let [
            Expr {
                kind: ExprKind::Bind(slot, rhs),
                ..
            },
        ] = args.as_slice()
        else {
            return None;
        };
        let ExprKind::Builtin(
            Builtin::RegexSearch(_) | Builtin::RegexMatchStart(_) | Builtin::RegexFullMatch,
            _,
        ) = &rhs.kind
        else {
            return None;
        };
        let groups = self.capture_layout(rhs)?;
        if narrowing::assigned_names(body)
            .iter()
            .any(|name| self.names.get(name) == Some(slot))
        {
            return None;
        }
        Some((*slot, groups))
    }

    /// Resolve only a selector whose membership is proved. Unknown names,
    /// negative indices and out-of-range requests still go through IndexError.
    fn capture_index(layout: Option<&CaptureLayout>, selector: &Expr) -> Option<usize> {
        if matches!(&selector.kind, ExprKind::Int(n) if n == "0") {
            return Some(0);
        }
        let groups = layout?;
        match &selector.kind {
            ExprKind::Str(name) => groups
                .iter()
                .position(|group| group.name.as_deref() == Some(name)),
            ExprKind::Int(index) => index.parse::<usize>().ok().filter(|n| *n < groups.len()),
            _ => None,
        }
    }

    /// Carries fixed capture names and participation through a successful search
    /// and through dominated, single-assignment local bindings.
    fn capture_layout(&self, value: &Expr) -> Option<CaptureLayout> {
        match &value.kind {
            ExprKind::Unwrap(inner) | ExprKind::Present(inner) => self.capture_layout(inner),
            ExprKind::Builtin(
                Builtin::RegexSearch(Some(pattern)) | Builtin::RegexMatchStart(Some(pattern)),
                _,
            ) => Some(CaptureLayout(pattern.clone())),
            ExprKind::Builtin(
                Builtin::RegexSearch(_)
                | Builtin::RegexMatchStart(_)
                | Builtin::RegexFullMatch
                | Builtin::RegexGroupDict,
                args,
            ) => self.capture_layout(&args[0]),
            ExprKind::Local(slot) => self
                .regex_guards
                .iter()
                .rev()
                .find(|(saved, _)| saved == slot)
                .map(|(_, groups)| groups.clone())
                .or_else(|| self.regex_locals.get(slot).cloned()),
            _ => self.globals.regex_groups(value),
        }
    }

    /// The loop body receives matches from exactly this iterator.
    pub(super) fn finditer_layout(
        &self,
        input: &Iteration,
        target: ast::StmtFor<'_>,
    ) -> Option<CaptureLayout> {
        let Iteration::Prepared(input) = input else {
            return None;
        };
        let [Statement::Assign(cursor, iterable)] = input.evaluate.as_slice() else {
            return None;
        };
        if !matches!(input.next.as_slice(), [Statement::Clear(_), Statement::IterNext { iterator, key, .. }]
            if iterator == cursor && *key == input.value)
        {
            return None;
        }
        let ExprKind::Builtin(Builtin::RegexFindIter, args) = &iterable.kind else {
            return None;
        };
        let name = target.target().as_name_expr()?;
        if narrowing::assigned_names(target.body()).contains(name.id()) {
            return None;
        }
        self.capture_layout(&args[0])
    }

    /// Infer an appended capture tuple or a field of a text findall row.
    /// The receiver, row layout and append are checked again in source order.
    pub(super) fn appended_groups(
        &self,
        value: ast::Expr<'_>,
        loop_: ast::StmtFor<'_>,
    ) -> Option<Type> {
        if let Some(field) = value.as_subscript_expr() {
            let item = loop_.target().as_name_expr()?;
            if field.value().as_name_expr()?.id() != item.id()
                || !field.slice().is_number_literal_expr()
            {
                return None;
            }
            let call = loop_.iter().as_call_expr()?;
            let subject = if self.graph.regex_pattern_method(self.module, call.func())
                == Some("re.Pattern.findall")
            {
                call.arguments().args().first()?
            } else if matches!(
                self.resolve(call.func()),
                Some(Binding::Intrinsic(Intrinsic::RegexRuns { split: false }))
            ) {
                call.arguments().args().get(1)?
            } else {
                return None;
            };
            // A text row is a string or a tuple of strings.
            return (self.graph.session.scalar_type(self.module, subject) == Some(Type::Str))
                .then_some(Type::Str);
        }
        let groups = value.as_call_expr()?.func().as_attribute_expr()?;
        if groups.attr().as_str() != "groups" {
            return None;
        }
        let search = if let Some(name) = groups.value().as_name_expr() {
            let assignment = loop_.body().iter().rev()
                .filter(|stmt| stmt.end() <= value.start())
                .find_map(|stmt| {
                    let assignment = stmt.as_assign_stmt()?;
                    matches!(&assignment.targets().slice(..).as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)]) if name.id() == target.id())
                        .then_some(assignment)
                })?;
            &assignment.value()
        } else {
            &groups.value()
        };
        let call = search.as_call_expr()?;
        let pattern = if matches!(
            self.resolve(call.func()),
            Some(Binding::Intrinsic(
                Intrinsic::RegexSearch | Intrinsic::RegexMatchStart | Intrinsic::RegexFullMatch
            ))
        ) {
            let flags = self.regex_flags(call, 2).ok()?;
            self.fixed_regex(call.arguments().args().first()?, flags)
                .ok()?
        } else {
            let method = call.func().as_attribute_expr()?;
            if !matches!(method.attr().as_str(), "search" | "match" | "fullmatch") {
                return None;
            }
            let pattern = method.value().as_name_expr()?;
            self.local(*self.names.get(pattern.id())?)
        };
        let group_type = match pattern.ty {
            Type::RegexPattern => Type::Str,
            Type::RegexBytesPattern => Type::Bytes,
            _ => return None,
        };
        let layout = self.capture_layout(&pattern)?;
        Some(
            self.types
                .tuple(self.group_types(&layout, group_type).collect()),
        )
    }

    fn group_types(&self, groups: &CaptureLayout, ty: Type) -> impl Iterator<Item = Type> {
        groups.iter().skip(1).map(move |group| {
            if group.required {
                ty
            } else {
                self.types.optional(ty)
            }
        })
    }

    pub(super) fn remember_regex_assignment(
        &mut self,
        stmt: ast::Stmt<'_>,
        body: &mut Vec<Statement>,
        start: usize,
        later: ast::Suite<'_>,
    ) {
        let [Statement::Assign(slot, value)] = &body[start..] else {
            return;
        };
        let dictionary = matches!(value.kind, ExprKind::Builtin(Builtin::RegexGroupDict, _));
        if dictionary && (self.module_scope || self.block_depth != 1) {
            return;
        }
        if !dictionary
            && !matches!(value.ty, Type::RegexPattern | Type::RegexBytesPattern)
            && !matches!(
                value.kind,
                ExprKind::Builtin(
                    Builtin::RegexCompile { .. }
                        | Builtin::RegexSearch(_)
                        | Builtin::RegexMatchStart(_)
                        | Builtin::RegexFullMatch,
                    _
                )
            )
        {
            return;
        }
        let name = match stmt.classify() {
            ast::StmtKind::Assign(assign)
                if let Some([ast::ExprKind::Name(name)]) = assign
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                name.id()
            }
            ast::StmtKind::AnnAssign(assign)
                if let ast::ExprKind::Name(name) = assign.target().classify() =>
            {
                name.id()
            }
            _ => return,
        };
        // A previously defined local function may load this binding at its
        // next call even when the remaining source never mentions the name.
        if dictionary
            && self
                .local_functions
                .values()
                .any(|f| f.may_capture(*slot, name))
        {
            return;
        }
        let Some(groups) = self.capture_layout(value) else {
            return;
        };
        if narrowing::assigned_names(later).contains(name) {
            return;
        }
        let slot = *slot;
        if self.module_scope || self.block_depth != 1 {
            // This assignment dominates only the rest of the current
            // block. A sibling arm or later iteration can use other groups.
            self.regex_guards.push((slot, groups));
            return;
        }
        let reads = dictionary.then(|| groupdict_reads(later, name));
        if reads.as_ref().is_some_and(|reads| reads.escapes) {
            return;
        }
        self.regex_locals.insert(slot, groups.clone());
        let Some(keys) = reads.and_then(|reads| reads.keys) else {
            return;
        };
        if keys.is_empty()
            || !keys
                .iter()
                .all(|key| groups.iter().any(|g| g.name.as_ref() == Some(key)))
        {
            return;
        }
        let ExprKind::Builtin(Builtin::RegexGroupDict, args) = &value.kind else {
            unreachable!()
        };
        let matched = self.hidden(args[0].ty);
        let mut captures = vec![Statement::Assign(matched, args[0].clone())];
        let optional = self.types.optional(if args[0].ty == Type::RegexBytesMatch {
            Type::Bytes
        } else {
            Type::Str
        });
        let mut fields = HashMap::new();
        for (index, group) in groups.iter().enumerate() {
            let Some(name) = group.name.as_ref().filter(|name| keys.contains(*name)) else {
                continue;
            };
            let field = self.hidden(optional);
            captures.push(Statement::Assign(
                field,
                Expr {
                    ty: optional,
                    kind: ExprKind::Builtin(
                        Builtin::RegexCapture {
                            operation: RegexCapture::Group,
                            known: true,
                        },
                        vec![self.local(matched), Expr::integer(index)],
                    ),
                },
            ));
            fields.insert(name.clone(), field);
        }
        // Repeated reads observe the same captured string. The original match
        // local may be rebound, and this assignment may displace a previous dict.
        captures.extend([Statement::Clear(matched), Statement::Clear(slot)]);
        body.truncate(start);
        statements::append_block(body, captures);
        self.regex_fields.insert(slot, fields);
    }

    /// Resolves a static read only when the dictionary binding cannot escape.
    pub(super) fn projected_group(&self, dictionary: &Expr, key: &Expr) -> Option<Expr> {
        let (ExprKind::Local(slot), ExprKind::Str(name)) = (&dictionary.kind, &key.kind) else {
            return None;
        };
        Some(self.local(*self.regex_fields.get(slot)?.get(name)?))
    }

    pub(super) fn required_group_key(&self, receiver: &Expr, key: &Expr) -> bool {
        let ExprKind::Str(name) = &key.kind else {
            return false;
        };
        self.capture_layout(receiver).is_some_and(|groups| {
            groups
                .iter()
                .any(|group| group.name.as_deref() == Some(name) && group.required)
        })
    }

    /// Accepts the optional flags parameter in either of its source spellings.
    fn regex_flags(&self, call: ast::ExprCall<'_>, required: usize) -> Result<i64, String> {
        let args = &call.arguments();
        let flags = match (
            args.args().len().checked_sub(required),
            args.keywords().len(),
        ) {
            (Some(0), 0) => return Ok(0),
            (Some(1), 0) => args.args().at(required),
            (Some(0), 1) if args.keywords().at(0).arg().as_deref() == Some("flags") => {
                args.keywords().at(0).value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "expected positional regex arguments and at most one flags argument",
                ));
            }
        };
        if self.debug_flags(flags) {
            // Emitting a fresh diagnostic uses the current Python stdout on each compile.
            return Err(self.unsupported_builtin("re.DEBUG", &flags));
        }
        let bits = self.fixed_flags(flags).ok_or_else(|| {
            error(self.source, &flags, "fixed regex flags must be literal integers or re.ASCII, re.DOTALL, re.IGNORECASE, re.MULTILINE, re.VERBOSE or re.UNICODE, optionally combined with |")
        })?;
        if bits & ASCII_FLAG != 0 && bits & UNICODE_FLAG != 0 {
            return Err(error(
                self.source,
                &flags,
                "ASCII and UNICODE flags are incompatible",
            ));
        }
        Ok(bits)
    }

    fn debug_flags(&self, expression: ast::Expr<'_>) -> bool {
        match expression.classify() {
            ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
                self.debug_flags(op.left()) || self.debug_flags(op.right())
            }
            ast::ExprKind::NumberLiteral(n) => {
                matches!(&n.value(), ast::Number::Int(value) if value.as_i64().is_some_and(|bits| bits & imre_regex::flags::DEBUG != 0))
            }
            _ => self.resolve(expression) == Some(Binding::Intrinsic(Intrinsic::REGEX_DEBUG)),
        }
    }

    /// UNICODE is already the matching mode for a str pattern, but is still a
    /// nonzero flag when re.search receives an already compiled Pattern.
    fn fixed_flags(&self, expression: ast::Expr<'_>) -> Option<i64> {
        match self.resolve(expression) {
            Some(Binding::Intrinsic(Intrinsic::RegexVerbose)) => return Some(VERBOSE_FLAG),
            Some(Binding::Intrinsic(Intrinsic::RegexIgnoreCase)) => return Some(IGNORECASE_FLAG),
            Some(Binding::Intrinsic(Intrinsic::RegexUnicode)) => return Some(UNICODE_FLAG),
            Some(Binding::Intrinsic(Intrinsic::RegexDotAll)) => return Some(DOTALL_FLAG),
            Some(Binding::Intrinsic(Intrinsic::RegexMultiline)) => return Some(MULTILINE_FLAG),
            Some(Binding::Intrinsic(Intrinsic::RegexAscii)) => return Some(ASCII_FLAG),
            _ => {}
        }
        match expression.classify() {
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "int")
                    && call.arguments().keywords().is_empty()
                    && let Some([flag]) = call.arguments().args().as_array() =>
            {
                self.fixed_flags(flag)
            }
            ast::ExprKind::BinOp(op) if op.op() == ast::Operator::BitOr => {
                Some(self.fixed_flags(op.left())? | self.fixed_flags(op.right())?)
            }
            ast::ExprKind::NumberLiteral(n) => {
                let ast::Number::Int(value) = &n.value() else {
                    return None;
                };
                let bits = value.as_i64()?;
                (bits
                    & !(ASCII_FLAG
                        | IGNORECASE_FLAG
                        | DOTALL_FLAG
                        | MULTILINE_FLAG
                        | UNICODE_FLAG
                        | VERBOSE_FLAG)
                    == 0)
                    .then_some(bits)
            }
            _ => None,
        }
    }

    pub(super) fn fixed_regex(&self, pattern: ast::Expr<'_>, flags: i64) -> Result<Expr, String> {
        self.parse_regex_literal(pattern, flags, false)
    }

    fn parse_regex_literal(
        &self,
        pattern: ast::Expr<'_>,
        flags: i64,
        substitution: bool,
    ) -> Result<Expr, String> {
        self.lower_fixed_regex(pattern, flags, substitution, None)
    }

    fn lower_fixed_regex(
        &self,
        pattern: ast::Expr<'_>,
        flags: i64,
        substitution: bool,
        computed: Option<&str>,
    ) -> Result<Expr, String> {
        let dotall = flags & DOTALL_FLAG != 0;
        let ascii = flags & ASCII_FLAG != 0;
        let verbose = flags & VERBOSE_FLAG != 0;
        let multiline = flags & MULTILINE_FLAG != 0;
        let (spelling, literal, alphabet, ty) = match pattern.classify() {
            _ if computed.is_some() || pattern.is_string_literal_expr() => {
                let text = if let Some(text) = computed {
                    text
                } else {
                    let literal = pattern.as_string_literal_expr().unwrap();
                    check_string(literal, self.source)?;
                    literal.value().to_str()
                };
                (
                    std::borrow::Cow::Borrowed(text),
                    unpacking::string(text),
                    imre_regex::Alphabet::text(flags),
                    Type::RegexPattern,
                )
            }
            ast::ExprKind::BytesLiteral(literal) => {
                if flags & IGNORECASE_FLAG != 0 {
                    return Err(
                        self.unsupported_builtin("bytes regex with re.IGNORECASE", &pattern)
                    );
                }
                if flags & UNICODE_FLAG != 0 {
                    return Err(error(
                        self.source,
                        &pattern,
                        "cannot use UNICODE flag with a bytes pattern",
                    ));
                }
                let bytes = literal.value().bytes().collect::<Vec<_>>();
                (
                    std::borrow::Cow::Owned(imre_regex::byte_pattern(&bytes)),
                    Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Bytes(bytes),
                    },
                    imre_regex::Alphabet::Bytes,
                    Type::RegexBytesPattern,
                )
            }
            _ => {
                return Err(error(
                    self.source,
                    &pattern,
                    "re.compile requires a literal str pattern",
                ));
            }
        };
        let bytes_pattern = ty == Type::RegexBytesPattern;
        let parsed = if substitution {
            imre_regex::translate_substitution_with_flags(
                &spelling, verbose, alphabet, multiline, dotall,
            )
        } else {
            imre_regex::translate_pattern_with_line_mode(
                &spelling,
                verbose,
                alphabet,
                dotall,
                !bytes_pattern,
                multiline,
            )
        }
        .map_err(|message| {
            if message == crate::fixed_regex::NEEDS_CLASS_WARNING {
                return self.unsupported_builtin("regex class warning", &pattern);
            }
            error(self.source, &pattern, &message)
        })?;
        if ascii && !bytes_pattern && spelling.contains("(?u:") {
            return Err(self.unsupported_builtin("re.compile", &pattern));
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::RegexCompile {
                    supplied_flags: u16::try_from(flags).expect("fixed regex flag bits"),
                    pattern: std::sync::Arc::new(parsed),
                },
                vec![literal],
            ),
        })
    }

    /// Fold only additions of fixed text whose bindings were already
    /// resolved by the checker. The original expression remains in the
    /// initializer so binding order, exceptions and allocation are visible.
    fn regex_spelling(&self, syntax: ast::Expr<'_>, value: &Expr, out: &mut String) -> Option<()> {
        if value.ty == Type::Str
            && let ast::ExprKind::BinOp(add) = syntax.classify()
            && add.op() == ast::Operator::Add
            && let ExprKind::Binary(Binary::Add, left, right, ..) = &value.kind
        {
            self.regex_spelling(add.left(), left, out)?;
            self.regex_spelling(add.right(), right, out)
        } else {
            if let Some(text) = self.globals.string_constant(self.types, value) {
                out.push_str(&text);
            } else if let ast::ExprKind::StringLiteral(text) =
                self.local_pattern_literal(syntax, value)?.node().classify()
            {
                out.push_str(text.value().to_str());
            } else {
                return None;
            }
            Some(())
        }
    }

    pub(super) fn compile_regex(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let bits = self.regex_flags(call, 1)?;
        let Some(pattern) = call.arguments().args().first() else {
            return Err(error(self.source, &call, "re.compile requires a pattern"));
        };
        if matches!(
            pattern.classify(),
            ast::ExprKind::StringLiteral(_) | ast::ExprKind::BytesLiteral(_)
        ) {
            return self.fixed_regex(pattern, bits);
        }
        if ast::helpers::is_constant(pattern) {
            return self.fixed_regex(pattern, bits);
        }
        // A computed spelling can have effects. Check and lower the
        // operand once even when a literal optimization does not apply.
        let value = self.expr(pattern)?;
        if pattern.is_bin_op_expr() {
            let mut spelling = String::new();
            if self
                .regex_spelling(pattern, &value, &mut spelling)
                .is_some()
            {
                let fixed = self.lower_fixed_regex(pattern, bits, false, Some(&spelling))?;
                return Ok(Expr {
                    ty: fixed.ty,
                    kind: ExprKind::Scope {
                        body: vec![Statement::Expr(value)],
                        value: Box::new(fixed),
                        clear: vec![],
                    },
                });
            }
        }
        if pattern.is_name_expr()
            && let Some(literal) = self.local_pattern_literal(pattern, &value)
        {
            return self.fixed_regex(literal.node(), bits);
        }
        self.compile_pattern_value(value, pattern, bits)
    }

    fn compile_pattern_value(
        &mut self,
        value: Expr,
        pattern: ast::Expr<'_>,
        bits: i64,
    ) -> Result<Expr, String> {
        if matches!(value.ty, Type::RegexPattern | Type::RegexBytesPattern) {
            if bits == 0 {
                return Ok(value);
            }
            let exception = Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind: exception_kind("ValueError").unwrap(),
                    message: Some(Box::new(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str(
                            "cannot process flags argument with a compiled pattern".into(),
                        ),
                    })),
                },
            };
            return Ok(Expr {
                ty: value.ty,
                kind: ExprKind::Builtin(Builtin::RaiseException, vec![value, exception]),
            });
        }
        if let Some(result) =
            self.map_protocol_arms(&value, &pattern, "re.compile", |checker, arm| {
                checker.compile_pattern_value(arm, pattern, bits)
            })?
        {
            return Ok(result);
        }
        let ty = match value.ty {
            Type::Str | Type::StrLiteral(_) => Type::RegexPattern,
            Type::Bytes if bits & IGNORECASE_FLAG != 0 => {
                return Err(self.unsupported_builtin("bytes regex with re.IGNORECASE", &pattern));
            }
            Type::Bytes if bits & UNICODE_FLAG != 0 => {
                return Err(error(
                    self.source,
                    &pattern,
                    "cannot use UNICODE flag with a bytes pattern",
                ));
            }
            Type::Bytes => Type::RegexBytesPattern,
            _ => return Err(self.unsupported_builtin("re.compile", &pattern)),
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::RegexCompileDynamic {
                    supplied_flags: u16::try_from(bits).expect("checked regex flags"),
                },
                vec![value],
            ),
        })
    }

    /// Only fixed patterns with a native collector and known result shape are accepted.
    pub(super) fn regex_runs(
        &mut self,
        call: ast::ExprCall<'_>,
        split: bool,
    ) -> Result<Expr, String> {
        let name = if split { "re.split" } else { "re.findall" };
        let (Some([pattern, text]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) else {
            return Err(self.unsupported_builtin(name, &call));
        };
        if !matches!(
            pattern.classify(),
            ast::ExprKind::StringLiteral(_) | ast::ExprKind::BytesLiteral(_)
        ) {
            return Err(error(
                self.source,
                &pattern,
                &format!("{name} requires a literal pattern to determine the result type"),
            ));
        }
        let receiver = self.fixed_regex(pattern, 0)?;
        self.collect_regex(call, receiver, text, split, name, false)
    }

    pub(super) fn compiled_regex_collection(
        &mut self,
        call: ast::ExprCall<'_>,
        split: bool,
        method: &'static str,
    ) -> Result<Expr, String> {
        let attribute = call
            .func()
            .as_attribute_expr()
            .expect("resolved Pattern method");
        let (Some([subject]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) else {
            return Err(self.unsupported_builtin(method, &call));
        };
        let receiver = self
            .expr(attribute.value())
            .map_err(|_| self.unsupported_builtin(method, &call))?;
        self.collect_regex(call, receiver, subject, split, method, true)
    }

    fn collect_regex(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        subject: ast::Expr<'_>,
        split: bool,
        method: &'static str,
        bound: bool,
    ) -> Result<Expr, String> {
        let kind = match receiver.ty {
            Type::RegexPattern => Type::Str,
            Type::RegexBytesPattern => Type::Bytes,
            _ => return Err(self.unsupported_builtin(method, &call)),
        };
        let layout = self
            .capture_layout(&receiver)
            .ok_or_else(|| self.unsupported_builtin(method, &call))?;
        if let Some(program) =
            crate::fixed_regex::collection(&layout.0, !split, kind == Type::Bytes)
        {
            let text = Self::string_value(self.expr(subject)?);
            if text.ty != kind {
                return Err(self.unsupported_builtin(method, &call));
            }
            let value = self.regex_collection_expr(program, split, kind, text);
            // Bound collectors must still evaluate the receiver before the subject.
            return Ok(if bound {
                Expr::scope(vec![Statement::Expr(receiver)], value, vec![])
            } else {
                value
            });
        }

        // With zero or one capture findall yields group 0 or 1 respectively.
        // Multiple captures yield tuples. Missing captures need empty strings.
        if !split && kind == Type::Str && layout.iter().all(|g| g.required) {
            let iterable = self.pattern_finditer(call, receiver, subject)?;
            let input = Iteration::Prepared(self.prepare_cursor(iterable, Type::RegexMatch));
            return self.collect_list_with(input, None, &call, |checker, row| {
                Ok(if layout.len() <= 2 {
                    Self::known_group(row, layout.len() - 1, kind)
                } else {
                    checker.capture_tuple(&layout, kind, row)
                })
            });
        }
        if bound {
            Err(self.unsupported_builtin(method, &call))
        } else {
            Err(error(
                self.source,
                &call,
                &format!("{method} has no native collector for this pattern"),
            ))
        }
    }

    fn regex_collection_expr(
        &mut self,
        program: imre_regex::Collection,
        split: bool,
        kind: Type,
        text: Expr,
    ) -> Expr {
        let element = match &program {
            imre_regex::Collection::Rows { fields, .. } => self.types.tuple(vec![kind; *fields]),
            _ => kind,
        };
        Expr {
            ty: self.types.list(element),
            kind: ExprKind::Builtin(Builtin::RegexCollect { program, split }, vec![text]),
        }
    }

    pub(super) fn escape_regex(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([arg]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "re.escape expects one str or bytes argument",
            ));
        };
        let value = self.expr(arg)?;
        self.escape_regex_value(value, arg)
    }

    pub(super) fn escape_regex_value(
        &self,
        value: Expr,
        arg: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let value = Self::string_value(value);
        if !matches!(value.ty, Type::Str | Type::Bytes) {
            return Err(error(self.source, &arg, "re.escape expects str or bytes"));
        }
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Builtin(Builtin::RegexEscape, vec![value]),
        })
    }

    fn literal_substitution(
        &mut self,
        pattern: ast::Expr<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<(imre_regex::LiteralEdges, Expr)>, String> {
        if let ast::ExprKind::StringLiteral(s) = pattern.classify() {
            check_string(s, self.source)?;
            return Ok(asserted_literal(s.value().to_str()));
        }
        let pattern = self.expr(pattern)?;
        escaped_literal(&pattern).map(Some).ok_or_else(|| {
            error(self.source, &call, "a dynamic substitution pattern requires an escaped string with supported word assertions")
        })
    }

    pub(super) fn sub_regex(
        &mut self,
        call: ast::ExprCall<'_>,
        counted: bool,
    ) -> Result<Expr, String> {
        if let Some([pattern, replacement, text]) = call.arguments().args().as_array()
            && call.arguments().keywords().is_empty()
            && let Some((edges, needle)) = self.literal_substitution(pattern, call)?
        {
            let replacement_value = self.expr_expected(replacement, Type::Str)?;
            let spelling = self
                .globals
                .string_constant(self.types, &replacement_value)
                .ok_or_else(|| {
                    error(
                        self.source,
                        &replacement,
                        "an escaped pattern requires a fixed replacement template",
                    )
                })?;
            let groups = [imre_regex::Capture {
                name: None,
                required: true,
            }];
            let template = crate::fixed_regex::replacement(&spelling, &groups)
                .map_err(|msg| error(self.source, &replacement, msg))?;
            let mut scope = calls::ArgumentScope::default();
            // Keep the module read, including a possible initialization error,
            // after the escaped argument and before the subject.
            let needle = if replacement.is_string_literal_expr() {
                needle
            } else {
                let needle = scope.hold(self, needle);
                scope.hold(self, replacement_value);
                needle
            };
            let subject = self.expr_expected(text, Type::Str)?;
            return Ok(scope.finish(Expr {
                ty: if counted {
                    self.types.tuple(vec![Type::Str, Type::Int])
                } else {
                    Type::Str
                },
                kind: ExprKind::Builtin(
                    Builtin::RegexLiteralSub(edges, template),
                    vec![needle, subject],
                ),
            }));
        }
        // The fourth positional operand in Python is count. Accept flags
        // only by keyword so an unsupported limit cannot become a flag.
        let Some((
            pattern @ ast::ExprKind::StringLiteral(_),
            ast::ExprKind::StringLiteral(replacement),
            text,
        )) = call
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1, node2]| (node0.classify(), node1.classify(), node2))
        else {
            return Err(error(
                self.source,
                &call,
                if counted {
                    "re.subn expects a literal str pattern, a literal str replacement, and a str input"
                } else {
                    "re.sub expects a literal str pattern, a literal str replacement, and a str input"
                },
            ));
        };
        let pattern = self.parse_regex_literal(pattern.view(), self.regex_flags(call, 3)?, true)?;
        self.pattern_sub(call, pattern, replacement, text, counted)
    }

    fn pattern_sub(
        &mut self,
        call: ast::ExprCall<'_>,
        pattern: Expr,
        replacement: ast::ExprStringLiteral<'_>,
        text: ast::Expr<'_>,
        counted: bool,
    ) -> Result<Expr, String> {
        check_string(replacement, self.source)?;
        let groups = self
            .capture_layout(&pattern)
            .filter(|layout| layout.0.progress != imre_regex::MatchProgress::Unrestricted)
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "regex substitution requires a fixed pattern whose empty matches are limited to the end",
                )
            })?;
        let template = crate::fixed_regex::replacement(replacement.value().to_str(), &groups)
            .map_err(|msg| error(self.source, &replacement, msg))?;
        Ok(Expr {
            ty: if counted {
                self.types.tuple(vec![Type::Str, Type::Int])
            } else {
                Type::Str
            },
            kind: ExprKind::Builtin(
                Builtin::RegexSub(template),
                vec![pattern, self.expr_expected(text, Type::Str)?],
            ),
        })
    }

    fn local_pattern_literal(
        &self,
        pattern: ast::Expr<'_>,
        value: &Expr,
    ) -> Option<syntax::Expression> {
        if value.ty != Type::Str || !matches!(value.kind, ExprKind::Local(_)) {
            return None;
        }
        self.graph
            .session
            .bound_string_literal(self.module, &pattern)
    }

    pub(super) fn search_regex(
        &mut self,
        call: ast::ExprCall<'_>,
        operation: Builtin,
    ) -> Result<Expr, String> {
        let flags = self.regex_flags(call, 2)?;
        let pattern = &call.arguments().args().at(0);
        let pattern = if matches!(
            pattern.classify(),
            ast::ExprKind::StringLiteral(_) | ast::ExprKind::BytesLiteral(_)
        ) {
            self.fixed_regex(*pattern, flags)?
        } else {
            let value = self.expr(*pattern)?;
            if let Some(literal) = self.local_pattern_literal(*pattern, &value)
                && let Ok(fixed) = self.fixed_regex(literal.node(), flags)
            {
                fixed
            } else if value.ty == Type::Str {
                let anchored = match operation {
                    Builtin::RegexMatchStart(_) => true,
                    Builtin::RegexSearch(_) => false,
                    _ => {
                        return Err(error(
                            self.source,
                            pattern,
                            "expected a literal or compiled regex pattern",
                        ));
                    }
                };
                if flags & MULTILINE_FLAG != 0 {
                    return Err(error(
                        self.source,
                        pattern,
                        "a runtime MULTILINE search requires a compiled pattern",
                    ));
                }
                if flags & (ASCII_FLAG | IGNORECASE_FLAG | DOTALL_FLAG) != 0 {
                    return Err(self.unsupported_builtin(
                        if anchored { "re.match" } else { "re.search" },
                        &call,
                    ));
                }
                // Evaluate both arguments before compiling the runtime pattern.
                let text = self.expr_expected(call.arguments().args().at(1), Type::Str)?;
                return Ok(Expr {
                    ty: self.types.optional(Type::RegexMatch),
                    kind: ExprKind::Builtin(
                        Builtin::RegexSearchText {
                            anchored,
                            verbose: flags & VERBOSE_FLAG != 0,
                        },
                        vec![value, text],
                    ),
                });
            } else {
                if flags != 0 {
                    return Err(error(
                        self.source,
                        pattern,
                        "cannot apply flags to a compiled pattern",
                    ));
                }
                if value.ty != Type::RegexBytesPattern {
                    self.expect(Type::RegexPattern, value.ty, pattern)?;
                }
                value
            }
        };
        let text = &call.arguments().args().at(1);
        if matches!(operation, Builtin::RegexFindIter) {
            self.pattern_finditer(call, pattern, *text)
        } else {
            self.pattern_search(pattern, *text, operation)
        }
    }

    fn pattern_search(
        &mut self,
        pattern: Expr,
        text: ast::Expr<'_>,
        operation: Builtin,
    ) -> Result<Expr, String> {
        let bytes_pattern = matches!(pattern.ty, Type::RegexBytesPattern | Type::Bytes);
        let subject_type = if bytes_pattern {
            Type::Bytes
        } else {
            Type::Str
        };
        let value = Self::string_value(self.expr(text)?);
        let result = self.types.optional(if bytes_pattern {
            Type::RegexBytesMatch
        } else {
            Type::RegexMatch
        });
        if self.types.is_text_bytes_union(value.ty) {
            return self.dispatch_builtin_argument(
                operation,
                result,
                ir::CallArgs::positional(vec![pattern, value]),
                1,
                &text,
            );
        }
        // Preserve the supplied argument's kind. The pattern's matcher owns
        // Python's wrong-subject exception after both operands have run.
        let value = if matches!(value.ty, Type::Str | Type::Bytes) {
            value
        } else {
            self.coerce(value, subject_type, &text)?
        };
        Ok(Expr {
            ty: result,
            kind: ExprKind::Builtin(operation, vec![pattern, value]),
        })
    }

    fn pattern_finditer(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        text: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if receiver.ty != Type::RegexPattern {
            return Err(error(self.source, &call, "finditer requires a str pattern"));
        }
        if !self
            .capture_layout(&receiver)
            .is_some_and(|layout| layout.0.progress != imre_regex::MatchProgress::Unrestricted)
        {
            return Err(error(
                self.source,
                &call,
                "finditer requires a known fixed pattern whose empty matches are limited to the end",
            ));
        }
        Ok(Expr {
            ty: self.types.cursor(Type::RegexMatch),
            kind: ExprKind::Builtin(
                Builtin::RegexFindIter,
                vec![receiver, self.expr_expected(text, Type::Str)?],
            ),
        })
    }

    /// A region bounds the engine, not the subject. Preserve its original
    /// type, ownership and positions even for a nonzero start offset.
    fn pattern_region(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        operation: Builtin,
    ) -> Result<Expr, String> {
        let (subject, result) = if receiver.ty == Type::RegexBytesPattern {
            (Type::Bytes, Type::RegexBytesMatch)
        } else {
            (Type::Str, Type::RegexMatch)
        };
        let params = [
            calls::parameter("string", subject, None),
            calls::parameter("pos", Type::Int, Some(Expr::integer(0))),
            calls::parameter("endpos", Type::Int, Some(Expr::integer(i64::MAX))),
        ];
        let arguments =
            self.arguments_with(call, &params, Some(receiver), |checker, index, node| {
                let value = checker.expr(node)?;
                if index != 0 {
                    return checker.coerce(powers::integer(value), Type::Int, &node);
                }
                let value = Self::string_value(value);
                if matches!(value.ty, Type::Str | Type::Bytes)
                    || checker.types.is_text_bytes_union(value.ty)
                {
                    Ok(value)
                } else {
                    checker.coerce(value, subject, &node)
                }
            })?;
        let actual = arguments.values[arguments.order[1]].ty;
        if self.types.is_text_bytes_union(actual) {
            return self.dispatch_builtin_argument(
                operation,
                self.types.optional(result),
                arguments,
                1,
                &call,
            );
        }
        if actual != subject {
            // The runtime checks both indices before the wrong-subject
            // exception. Keep diagnostics from any nested calls.
            self.graph.checked_overload(self.module, call.range());
        }
        Ok(self.ordered_builtin(operation, self.types.optional(result), arguments))
    }

    /// A bare re.Pattern or re.Match can carry either kind of native
    /// regex owner. Hold the receiver once and project the active tag
    /// before invoking the corresponding concrete operation. The engine
    /// still checks the actual subject kind after argument evaluation.
    pub(super) fn regex_union_method(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let (slot, test, text, binary) = self
            .split_protocol_union(receiver.ty)
            .expect("non-null regex pair");
        let method = attribute.attr().as_str();
        if !matches!(
            (text.ty, method),
            (Type::RegexPattern, "match" | "fullmatch" | "search")
                | (
                    Type::RegexMatch,
                    "group" | "start" | "end" | "span" | "groupdict"
                )
        ) {
            return Err(self.unsupported_builtin("an operation on a text or bytes regex", &call));
        }
        let mut yes = self.regex_method(text, attribute, call)?;
        let mut no = self.regex_method(binary, attribute, call)?;
        let ty = if method == "groupdict" {
            // This builtin always constructs a new dictionary. Select its
            // element layout before insertion. Widening an existing mutable
            // mapping would invalidate the representation of its aliases.
            let capture = self
                .types
                .declared_union(&[Type::Str, Type::Bytes])
                .unwrap();
            let mapping = self.types.dict(Type::Str, self.types.optional(capture));
            yes.ty = mapping;
            no.ty = mapping;
            mapping
        } else {
            self.types
                .declared_union(&[yes.ty, no.ty])
                .ok_or_else(|| self.unsupported_builtin("a mixed regex return layout", &call))?
        };
        let yes = self.coerce(yes, ty, &call)?;
        let no = self.coerce(no, ty, &call)?;
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, receiver)],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
                }),
                clear: vec![slot],
            },
        })
    }

    pub(super) fn regex_method(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if receiver.ty == Type::RegexPattern && attribute.attr().as_str() == "findall" {
            return Err(self.unsupported_builtin("re.Pattern.findall", &call));
        }
        let method = attribute.attr().as_str();
        let args = call.arguments().args();
        let pattern = matches!(receiver.ty, Type::RegexPattern | Type::RegexBytesPattern);
        if pattern && (args.len() > 1 || !call.arguments().keywords().is_empty()) {
            let operation = match method {
                "search" => Some(Builtin::RegexSearch(None)),
                "match" => Some(Builtin::RegexMatchStart(None)),
                "fullmatch" => Some(Builtin::RegexFullMatch),
                _ => None,
            };
            if let Some(operation) = operation {
                return self.pattern_region(call, receiver, operation);
            }
        }
        self.reject_builtin_keywords(call)?;
        if pattern {
            return match (method, args) {
                ("finditer", items0) if let Some([text]) = items0.as_array() => {
                    self.pattern_finditer(call, receiver, text)
                }
                ("fullmatch", items0) if let Some([text]) = items0.as_array() => {
                    self.pattern_search(receiver, text, Builtin::RegexFullMatch)
                }
                ("sub" | "subn", items0)
                    if let Some((ast::ExprKind::StringLiteral(replacement), text)) = items0
                        .as_array()
                        .map(|[node0, node1]| (node0.classify(), node1))
                        && receiver.ty == Type::RegexPattern =>
                {
                    self.pattern_sub(call, receiver, replacement, text, method == "subn")
                }
                ("search", items0) if let Some([text]) = items0.as_array() => {
                    self.pattern_search(receiver, text, Builtin::RegexSearch(None))
                }
                ("match", items0) if let Some([text]) = items0.as_array() => {
                    self.pattern_search(receiver, text, Builtin::RegexMatchStart(None))
                }
                _ => Err(error(
                    self.source,
                    &call,
                    "a regex pattern supports search, match, fullmatch, finditer, and sub or subn with a literal replacement",
                )),
            };
        }
        self.regex_capture(
            receiver,
            method,
            imre_ast::ExpressionSequence::Multiple(args),
            &call,
        )
    }

    fn known_group(receiver: Expr, index: usize, ty: Type) -> Expr {
        Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::RegexCapture {
                    operation: RegexCapture::Group,
                    known: true,
                },
                vec![receiver, Expr::integer(index)],
            ),
        }
    }

    fn capture_tuple(&mut self, groups: &CaptureLayout, group_type: Type, receiver: Expr) -> Expr {
        let slot = self.hidden(receiver.ty);
        let fields: Vec<_> = self
            .group_types(groups, group_type)
            .enumerate()
            .map(|(index, ty)| Self::known_group(self.local(slot), index + 1, ty))
            .collect();
        let ty = self
            .types
            .tuple(fields.iter().map(|field| field.ty).collect());
        Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, receiver)],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Tuple(fields),
                }),
                clear: vec![slot],
            },
        }
    }

    pub(super) fn regex_capture(
        &mut self,
        receiver: Expr,
        method: &str,
        args: imre_ast::ExpressionSequence<'_>,
        call: &impl Ranged,
    ) -> Result<Expr, String> {
        // The implicit group zero exists for every match, independently of the pattern.
        let layout = match (method, args.len()) {
            ("groups", 0) | (_, 1) => self.capture_layout(&receiver),
            _ => None,
        };
        let match_type = self.types.payload(receiver.ty).unwrap_or(receiver.ty);
        let group_type = if match_type == Type::RegexBytesMatch {
            Type::Bytes
        } else {
            Type::Str
        };
        let nullable = self.types.payload(receiver.ty).is_some();
        let require_receiver = |receiver| {
            if nullable {
                records::require_object_receiver(receiver, match_type, method)
            } else {
                receiver
            }
        };
        if method == "groupdict" && args.is_empty() {
            return Ok(Expr {
                ty: self.types.dict(Type::Str, self.types.optional(group_type)),
                kind: ExprKind::Builtin(Builtin::RegexGroupDict, vec![require_receiver(receiver)]),
            });
        }
        if method == "groups" && args.is_empty() {
            let groups = layout.ok_or_else(|| {
                error(
                    self.source,
                    call,
                    "groups() requires a statically known fixed pattern",
                )
            })?;
            return Ok(self.capture_tuple(&groups, group_type, require_receiver(receiver)));
        }
        if !matches!(method, "group" | "start" | "end" | "span") || args.len() > 1 {
            return Err(error(
                self.source,
                call,
                "a regex match supports group(), start(), end(), span(), groups(), and groupdict()",
            ));
        }
        let (selector, index) = if let Some([arg]) = args.as_array() {
            let mut selector = calls::scalar_literal(arg, self.source)
                .ok()
                .filter(|value| matches!(value.ty, Type::Int | Type::Str))
                .ok_or_else(|| {
                    error(
                        self.source,
                        &arg,
                        "regex groups require a literal integer index or string name",
                    )
                })?;

            if let ExprKind::Unary(UnaryOp::USub, inner) = &selector.kind
                && matches!(&inner.kind, ExprKind::Int(value) if value == "0")
            {
                selector.kind = ExprKind::Int("0".into());
            }
            let index = Self::capture_index(layout.as_ref(), &selector);
            (Some(selector), index)
        } else {
            (None, Some(0))
        };
        let capture = |operation, ty, receiver, selector: Option<Expr>| Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::RegexCapture {
                    operation,
                    known: index.is_some(),
                },
                std::iter::once(receiver).chain(selector).collect(),
            ),
        };
        if method == "span" {
            let slot = self.hidden(match_type);
            let bounds = [RegexCapture::Start, RegexCapture::End]
                .into_iter()
                .map(|operation| capture(operation, Type::Int, self.local(slot), selector.clone()))
                .collect();
            let ty = self.types.tuple(vec![Type::Int, Type::Int]);
            return Ok(Expr {
                ty,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(slot, require_receiver(receiver))],
                    value: Box::new(Expr {
                        ty,
                        kind: ExprKind::Tuple(bounds),
                    }),
                    clear: vec![slot],
                },
            });
        }
        let (operation, ty) = if method == "group" {
            let ty = if index == Some(0)
                || index.is_some_and(|index| {
                    layout.as_ref().is_some_and(|groups| groups[index].required)
                }) {
                group_type
            } else {
                self.types.optional(group_type)
            };
            (RegexCapture::Group, ty)
        } else {
            (
                if method == "end" {
                    RegexCapture::End
                } else {
                    RegexCapture::Start
                },
                Type::Int,
            )
        };
        let value = capture(operation, ty, receiver, selector);

        Ok(value)
    }
}

/// An alias or mutation invalidates even required-key narrowing. Other reads
/// keep that narrowing but only literal, local lookups can replace the dictionary.
struct GroupdictReads {
    escapes: bool,
    keys: Option<HashSet<String>>,
}

fn groupdict_reads(body: ast::Suite<'_>, name: &str) -> GroupdictReads {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
    struct Reads<'a> {
        name: &'a str,
        uses: GroupdictReads,
    }
    impl Reads<'_> {
        fn key(&mut self, expr: ast::Expr<'_>) {
            if let ast::ExprKind::StringLiteral(text) = expr.classify() {
                if let Some(keys) = &mut self.uses.keys {
                    keys.insert(text.value().to_str().to_owned());
                }
            } else {
                self.uses.keys = None;
            }
        }
    }
    impl<'ast> Visitor<'ast> for Reads<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
            if matches!(
                stmt.classify(),
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
            ) {
                self.uses.keys = None;
            }
            walk_stmt(self, stmt.classify());
        }
        fn visit_expr(&mut self, value: ast::Expr<'ast>) {
            let local = |expr: ast::Expr<'_>| matches!(expr.classify(), ast::ExprKind::Name(n) if n.id() == self.name);
            match value.classify() {
                ast::ExprKind::Subscript(sub)
                    if sub.ctx() == ast::ExprContext::Load && local(sub.value()) =>
                {
                    self.key(sub.slice());
                    self.visit_expr(sub.slice())
                }
                ast::ExprKind::Call(call) if matches!(call.func().classify(), ast::ExprKind::Attribute(attr) if attr.attr().as_str() == "get" && local(attr.value())) =>
                {
                    if let Some([key]) = call.arguments().args().as_array()
                        && call.arguments().keywords().is_empty()
                    {
                        self.key(key);
                    } else {
                        self.uses.keys = None;
                    }
                    self.visit_arguments(call.arguments())
                }
                ast::ExprKind::ListComp(_)
                | ast::ExprKind::DictComp(_)
                | ast::ExprKind::SetComp(_)
                | ast::ExprKind::Generator(_)
                | ast::ExprKind::Lambda(_) => {
                    // Comprehensions and closures can move reads into another function.
                    self.uses.keys = None;
                    walk_expr(self, value.classify());
                }
                _ if local(value) => self.uses.escapes = true,
                _ => walk_expr(self, value.classify()),
            }
        }
    }
    let mut reads = Reads {
        name,
        uses: GroupdictReads {
            escapes: false,
            keys: Some(HashSet::new()),
        },
    };
    reads.visit_body(body);
    reads.uses
}
