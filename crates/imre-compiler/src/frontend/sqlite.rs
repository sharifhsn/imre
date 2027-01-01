//! SQLite consumes a nonescaping cursor. Keep the SQL, parameters and
//! connection rooted until the entire operation completes.
use super::*;
use imre_ast::sqlite::{Control, Execute};

pub(super) const CURSOR: &str =
    "discard the sqlite3 cursor or immediately call execute(...).fetchone() or fetchall()";

pub(super) fn cursor(value: &Expr) -> bool {
    matches!(
        value.kind,
        ExprKind::Builtin(Builtin::SqliteExecute(Execute::Discard | Execute::Many), _)
    )
}

impl Checker<'_> {
    pub(super) fn sqlite_fetch(
        &self,
        mut query: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let ExprKind::Builtin(Builtin::SqliteExecute(mode @ Execute::Discard), _) = &mut query.kind
        else {
            return Err(error(
                self.source,
                &call,
                "discard the sqlite3.executemany cursor",
            ));
        };
        let method = call.func().as_attribute_expr().expect("chained method");
        let row = self.types.sqlite_row();
        (*mode, query.ty) = match method.attr().as_str() {
            "fetchone" if call.arguments().is_empty() => (Execute::One, self.types.optional(row)),
            "fetchall" if call.arguments().is_empty() => (Execute::All, self.types.list(row)),
            _ => return Err(error(self.source, &call, CURSOR)),
        };
        Ok(query)
    }

    pub(super) fn sqlite_method(
        &mut self,
        db: Expr,
        method: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let mode = match method {
            "execute" => Execute::Discard,
            "executemany" => Execute::Many,
            _ => {
                let op = match method {
                    "commit" if call.arguments().is_empty() => Control::Commit,
                    "rollback" if call.arguments().is_empty() => Control::Rollback,
                    "close" if call.arguments().is_empty() => Control::Close,
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            "supported sqlite3 methods are execute, executemany, commit(), rollback() and close()",
                        ));
                    }
                };
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::SqliteControl(op), vec![db]),
                });
            }
        };
        self.reject_builtin_keywords(call)?;
        let (sql, params) = match call.arguments().args() {
            items0
                if let Some([sql]) = items0.as_array()
                    && mode == Execute::Discard =>
            {
                (sql, None)
            }
            items0 if let Some([sql, params]) = items0.as_array() => (sql, Some(params)),
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "use execute(sql[, parameters]) or executemany(sql, parameters)",
                ));
            }
        };
        let statement = self.expr_expected(sql, Type::Str)?;
        let ExprKind::Str(text) = &statement.kind else {
            return Err(error(
                self.source,
                &sql,
                "sqlite3 requires literal SQL with bound parameters for variable values",
            ));
        };
        // The statement cache trims Unicode whitespace. SQLite itself only
        // skips SQL whitespace, so trimming more could turn invalid SQL into a write.
        if text.trim() != text.trim_ascii() {
            return Err(error(
                self.source,
                &sql,
                "use ASCII SQL whitespace around statements",
            ));
        }
        if mode == Execute::Many
            && text
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word.eq_ignore_ascii_case("returning"))
        {
            return Err(error(
                self.source,
                &sql,
                "sqlite3.executemany cannot consume RETURNING rows. Use execute instead",
            ));
        }
        if text
            .split_once(';')
            .is_some_and(|(_, tail)| !tail.trim_ascii().is_empty())
        {
            return Err(error(
                self.source,
                &sql,
                "sqlite3 permits only one trailing semicolon in SQL",
            ));
        }
        let mut args = vec![db, statement];
        if let Some(params) = params {
            let value = self.expr(params)?;
            let tuple = if mode == Execute::Many {
                self.types.element(value.ty).ok_or_else(|| {
                    error(
                        self.source,
                        &params,
                        "sqlite3.executemany requires a list of tuples",
                    )
                })?
            } else {
                value.ty
            };
            if !self.types.is_plain_tuple(tuple)
                || !self.types.fields(tuple).unwrap().iter().all(|ty| {
                    matches!(
                        ty,
                        Type::Int
                            | Type::Float
                            | Type::Bool
                            | Type::Str
                            | Type::StrLiteral(_)
                            | Type::Bytes
                            | Type::None
                    )
                })
            {
                return Err(error(
                    self.source,
                    &params,
                    "sqlite3 parameters must be tuples of int, float, bool, str, bytes or None",
                ));
            }
            args.push(value);
        }
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::SqliteExecute(mode), args),
        })
    }
}
