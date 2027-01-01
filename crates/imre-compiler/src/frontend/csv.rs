//! A fixed dialect and a live source produce a first-class, single-pass reader.

use super::*;

impl Checker<'_> {
    pub(super) fn csv_row_type(&self, reader: Type) -> Type {
        match reader {
            Type::CsvReader(ir::CsvRows::Lists) => self.types.list(Type::Str),
            Type::CsvReader(ir::CsvRows::Dicts) => Type::CsvRow,
            _ => unreachable!("expected a CSV reader"),
        }
    }

    pub(super) fn csv_field(
        &mut self,
        row: Expr,
        key: ast::Expr<'_>,
        required: bool,
    ) -> Result<Expr, String> {
        let index = self.expr(key)?;
        let ty = match index.ty {
            Type::Str | Type::StrLiteral(_) => self.types.optional(Type::Str),
            Type::None if required => self.types.list(Type::Str),
            Type::None => self.types.optional(self.types.list(Type::Str)),
            _ => return Err(error(self.source, &key, "CSV row keys must be str or None")),
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::CsvField { required }, vec![row, index]),
        })
    }

    pub(super) fn csv_reader(
        &mut self,
        call: ast::ExprCall<'_>,
        rows: ir::CsvRows,
    ) -> Result<Expr, String> {
        let dictionary = rows == ir::CsvRows::Dicts;
        let (lines, mut dialect) = match call.arguments().args() {
            items0 if let Some([lines]) = items0.as_array() => (lines, None),
            _ if dictionary => {
                return Err(error(
                    self.source,
                    &call,
                    "csv.DictReader requires one positional source and an implicit header",
                ));
            }
            items0 if let Some([lines, dialect]) = items0.as_array() => (lines, Some(dialect)),
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "csv.reader expects a source and optional dialect",
                ));
            }
        };
        let input = if matches!(lines.classify(), ast::ExprKind::List(_)) {
            self.expr_expected(lines, self.types.list(Type::Str))?
        } else {
            self.expr(lines)?
        };
        if !matches!(input.ty, Type::TextIO | Type::TextWrapper | Type::StringIO)
            && input.ty != Type::Str
            && self.types.element(input.ty) != Some(Type::Str)
        {
            return Err(error(
                self.source,
                &lines,
                "csv.reader requires TextIO, str or list[str]",
            ));
        }
        for option in call.arguments().keywords() {
            if option.arg().as_deref() == Some("dialect")
                && dialect.replace(option.value()).is_some()
            {
                return Err(error(self.source, &option, "repeated csv.reader dialect"));
            }
        }
        let (mut delimiter, mut quote, mut escape, mut flags) = (',', Some('"'), None, 1);
        if dictionary {
            flags |= 32;
            // DictReader supplies the named "excel" dialect by default.
            if dialect.is_none() {
                flags |= 8;
            }
        }
        match dialect {
            None => {}
            Some(v) if v.is_none_literal_expr() => {}
            items0
                if let Some(ast::ExprKind::StringLiteral(name)) =
                    items0.map(|node| node.classify()) =>
            {
                check_string(name, self.source)?;
                // Named dialects inherit their quoting mode even when quotechar is overridden.
                flags |= 8;
                match name.value().to_str() {
                    "excel" | "unix" => {}
                    "excel-tab" => delimiter = '\t',
                    _ => flags |= 16, // Registry lookup follows source iterator construction.
                }
            }
            Some(value) => {
                return Err(error(
                    self.source,
                    &value,
                    "expected a literal CSV dialect name",
                ));
            }
        }
        let mut args = vec![input];
        let mut seen = HashSet::new();
        for option in call.arguments().keywords() {
            let name = option.arg().map(|id| id.as_str()).unwrap_or("");
            if !seen.insert(name) {
                return Err(error(self.source, &option, "repeated csv.reader option"));
            }
            match name {
                "dialect" => {}
                "fieldnames" | "restkey" | "restval" if dictionary => {
                    if !matches!(option.value().classify(), ast::ExprKind::NoneLiteral(_)) {
                        return Err(error(
                            self.source,
                            &option,
                            "csv.DictReader requires the default fieldnames, restkey and restval",
                        ));
                    }
                }
                "lineterminator" => args.extend(self.csv_terminator(option.value())?),
                "delimiter" | "quotechar" | "escapechar" => {
                    let value = match option.value().classify() {
                        ast::ExprKind::NoneLiteral(_) if name != "delimiter" => None,
                        ast::ExprKind::StringLiteral(s)
                            if s.value().to_str().chars().count() == 1 =>
                        {
                            check_string(s, self.source)?;
                            s.value().to_str().chars().next()
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                &option,
                                "expected a literal CSV character",
                            ));
                        }
                    };
                    match name {
                        "delimiter" => delimiter = value.unwrap(),
                        "quotechar" => quote = value,
                        _ => escape = value,
                    }
                }
                "doublequote" | "skipinitialspace" | "strict" => {
                    // Fold scalar literals only: a container display may evaluate user code.
                    let value = match option.value().classify() {
                        ast::ExprKind::UnaryOp(op)
                            if matches!(op.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub)
                                && op.operand().is_number_literal_expr() =>
                        {
                            op.operand()
                        }
                        value if value.view().is_literal_expr() => value.view(),
                        _ => {
                            return Err(error(
                                self.source,
                                &option,
                                "expected a literal CSV switch",
                            ));
                        }
                    };
                    if let ast::ExprKind::StringLiteral(text) = value.classify() {
                        check_string(text, self.source)?;
                    }
                    let enabled = ast::helpers::Truthiness::from_expr(value, |_| false)
                        .into_bool()
                        .expect("scalar literals have fixed truth values");
                    let bit = match name {
                        "doublequote" => 1,
                        "skipinitialspace" => 2,
                        _ => 4,
                    };
                    if enabled {
                        flags |= bit;
                    } else {
                        flags &= !bit;
                    }
                }
                _ => {
                    return Err(error(
                        self.source,
                        &option,
                        "unsupported csv.reader dialect or option",
                    ));
                }
            }
        }
        Ok(Expr {
            ty: Type::CsvReader(rows),
            kind: ExprKind::Builtin(
                Builtin::CsvReader {
                    delimiter,
                    quote,
                    escape,
                    flags,
                },
                args,
            ),
        })
    }
    /// Forward the checked text or the exact invalid type name to the runtime.
    /// Validation follows source iteration, including a closed file's own error.
    fn csv_terminator(&mut self, option: ast::Expr<'_>) -> Result<[Expr; 2], String> {
        let value = Self::enum_text(self.expr(option)?);
        let ty = value.ty;
        let payload = self.types.payload(ty);
        let string = |name: &str| Expr {
            ty: Type::Str,
            kind: ExprKind::Str(name.to_owned()),
        };
        if matches!(payload.unwrap_or(ty), Type::Str | Type::StrLiteral(_)) {
            return Ok([value, string("NoneType")]);
        }
        let concrete = payload.unwrap_or(ty);
        let record = self
            .types
            .namedtuple_definition(concrete)
            .and_then(|definition| self.types.namedtuple(definition));
        let invalid = match concrete {
            Type::None => "NoneType",
            Type::Bool => "bool",
            Type::Int => "int",
            Type::Float => "float",
            Type::Bytes => "bytes",
            Type::ListInt | Type::List(_) => "list",
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Tuple(_) => record
                .as_ref()
                .map_or("tuple", |record| record.name.as_str()),
            Type::Class(id) => self.classes.declarations.definitions[id].name.as_str(),
            _ => {
                return Err(error(
                    self.source,
                    &option,
                    "unsupported csv.reader lineterminator type",
                ));
            }
        };
        let invalid = string(invalid);
        let name = if payload.is_some() {
            let slot = self.hidden(ty);
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![self.local(slot)]),
            };
            Expr {
                ty: Type::Str,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(slot, value)],
                    clear: vec![slot],
                    value: Box::new(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Conditional(
                            Box::new(test),
                            Box::new(string("NoneType")),
                            Box::new(invalid),
                        ),
                    }),
                },
            }
        } else {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(value)],
                    clear: vec![],
                    value: Box::new(invalid),
                },
            }
        };
        let absent = Expr::absent(self.types.optional(Type::Str));
        Ok([absent, name])
    }
}

impl Checker<'_> {
    pub(super) fn csv_writer(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let Some([stream]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "csv.writer requires a text output stream",
            ));
        };
        let stream = self.expr(stream)?;
        if !matches!(stream.ty, Type::TextIO | Type::TextWrapper | Type::StringIO) {
            return Err(error(
                self.source,
                &call,
                "csv.writer requires a text output stream",
            ));
        }
        let (mut delimiter, mut quote) = (',', '"');
        let mut terminator = Expr {
            ty: Type::Str,
            kind: ExprKind::Str("\r\n".into()),
        };
        let mut seen = HashSet::new();
        for option in call.arguments().keywords() {
            let name = option.arg().map(|id| id.as_str()).unwrap_or_default();
            if !seen.insert(name) {
                return Err(error(self.source, &option, "duplicate csv.writer option"));
            }
            match name {
                "delimiter" | "quotechar" => {
                    let ast::ExprKind::StringLiteral(s) = option.value().classify() else {
                        return Err(error(
                            self.source,
                            &option,
                            "expected a literal CSV character",
                        ));
                    };
                    check_string(s, self.source)?;
                    let mut chars = s.value().to_str().chars();
                    let (Some(ch), None) = (chars.next(), chars.next()) else {
                        return Err(error(
                            self.source,
                            &option,
                            "expected a literal CSV character",
                        ));
                    };
                    if name == "delimiter" {
                        delimiter = ch;
                    } else {
                        quote = ch;
                    }
                }
                "lineterminator" => {
                    terminator = self.expr_expected(option.value(), Type::Str)?;
                    if terminator.ty != Type::Str {
                        return Err(error(
                            self.source,
                            &option,
                            "csv.writer lineterminator requires str",
                        ));
                    }
                }
                _ => return Err(error(self.source, &option, "unsupported csv.writer option")),
            }
        }
        Ok(Expr {
            ty: Type::CsvWriter,
            kind: ExprKind::Builtin(
                Builtin::CsvWriter { delimiter, quote },
                vec![stream, terminator],
            ),
        })
    }

    pub(super) fn csv_write(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let Some([row]) = call.arguments().args().as_array() else {
            return Err(self.unsupported_builtin("csv.writer method", &call));
        };
        if !call.arguments().keywords().is_empty() {
            return Err(self.unsupported_builtin("csv.writer method", &call));
        }
        let strings = self.types.list(Type::Str);
        let (ty, expected, op, reason) = match name {
            "writerow" => (
                Type::Int,
                strings,
                Builtin::CsvWriteRow,
                "writerow requires list[str]",
            ),
            "writerows" => (
                Type::None,
                self.types.list(strings),
                Builtin::CsvWriteRows,
                "writerows requires list[list[str]]",
            ),
            _ => return Err(self.unsupported_builtin("csv.writer method", &call)),
        };
        let input = self.expr_expected(row, expected)?;
        if input.ty != expected {
            return Err(error(self.source, &row, reason));
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(op, vec![receiver, input]),
        })
    }
}
