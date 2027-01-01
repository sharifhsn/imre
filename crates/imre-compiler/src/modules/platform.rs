//! Select module declarations behind a target-proven sys.platform guard.
//! Inspect the original parsed file after syntax and binding validation.
//! Only the semantic parser view changes. Every selected token keeps its
//! byte offsets, source line and column in the original module.

use super::{ModuleId, Session, SourceModule};
use ruff_python_ast::{self as ast, token::TokenKind};
use ruff_text_size::{Ranged, TextRange};

/// Match the runtime's sys.platform for the *executable* target.
pub(super) fn name(os: Option<&'static str>) -> Option<&'static str> {
    match os.unwrap_or(std::env::consts::OS) {
        "unknown" => None,
        "macos" => Some("darwin"),
        "windows" => Some("win32"),
        other => Some(other),
    }
}

struct Guard<'a> {
    session: &'a Session,
    id: ModuleId,
    module: &'a SourceModule,
    platform: &'a str,
}

impl Guard<'_> {
    /// Require the exact preceding, eager import to be the unique
    /// reaching binding. A local object called sys proves nothing.
    fn reads_platform(&self, expr: ast::Expr<'_>) -> bool {
        let (root, member) = match expr.classify() {
            ast::ExprKind::Attribute(attr) if attr.attr().as_str() == "platform" => {
                (attr.value(), false)
            }
            ast::ExprKind::Name(_) => (expr, true),
            _ => return false,
        };
        let Some(root_name) = root.as_name_expr() else {
            return false;
        };
        self.module
            .parsed
            .suite()
            .iter()
            .take_while(|stmt| stmt.start() < expr.start())
            .any(|stmt| {
                let (aliases, symbol) = match stmt.classify() {
                    ast::StmtKind::Import(import) if !member && !import.is_lazy() => {
                        (&import.names(), "sys")
                    }
                    ast::StmtKind::ImportFrom(import)
                        if member
                            && !import.is_lazy()
                            && import.level() == 0
                            && import.module().as_deref() == Some("sys") =>
                    {
                        (&import.names(), "platform")
                    }
                    _ => return false,
                };
                aliases.iter().any(|alias| {
                    alias.name().as_str() == symbol
                        && alias.asname().as_ref().unwrap_or(&alias.name()).as_str()
                            == root_name.id()
                        && self.session.has_binding_at(
                            self.id,
                            root,
                            alias.range(),
                            &self.module.parsed,
                        )
                })
            })
    }

    /// An unknown operand in an evaluated position forbids selection,
    /// even if a later operand would decide the result unconditionally.
    fn truth(&self, expr: ast::Expr<'_>) -> Option<bool> {
        fn literal(expr: ast::Expr<'_>) -> Option<&str> {
            Some(expr.as_string_literal_expr()?.value().to_str())
        }
        match expr.classify() {
            ast::ExprKind::BoolOp(op) => {
                let and = op.op() == ast::BoolOp::And;
                for operand in op.values() {
                    if self.truth(operand)? != and {
                        return Some(!and);
                    }
                }
                Some(and)
            }
            ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => {
                Some(!self.truth(op.operand())?)
            }
            ast::ExprKind::Call(call) if call.arguments().keywords().is_empty() => {
                let method = call.func().as_attribute_expr()?;
                let [arg] = call.arguments().args().as_array()?;
                let value = literal(arg)?;
                if !self.reads_platform(method.value()) {
                    return None;
                }
                match method.attr().as_str() {
                    "startswith" => Some(self.platform.starts_with(value)),
                    "endswith" => Some(self.platform.ends_with(value)),
                    _ => None,
                }
            }
            ast::ExprKind::Compare(test) => {
                let [left, right] = test.operands().as_array()?;
                let [op] = test.ops().as_array()?;
                let text = literal(right)?;
                if !self.reads_platform(left) {
                    return None;
                }
                match op {
                    ast::CmpOp::Eq => Some(self.platform == text),
                    ast::CmpOp::NotEq => Some(self.platform != text),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn selected<'a>(&self, guard: ast::StmtIf<'a>) -> Option<ast::Suite<'a>> {
        if self.truth(guard.test())? {
            return Some(guard.body());
        }
        for clause in guard.elif_else_clauses() {
            if let Some(test) = &clause.test()
                && !self.truth(*test)?
            {
                continue;
            }
            return Some(clause.body());
        }
        Some(Default::default())
    }
}

/// Every alternative publishes imports. Only the selected imports should
/// participate in resolution, including the initializers of their providers.
/// Mixed import/value chains retain the existing conditional binding rules.
fn import_arms(branch: ast::StmtIf<'_>) -> bool {
    branch
        .body()
        .iter()
        .chain(branch.elif_else_clauses().iter().flat_map(|arm| arm.body()))
        .all(|stmt| match stmt.classify() {
            ast::StmtKind::Import(i) => !i.is_lazy(),
            ast::StmtKind::ImportFrom(i) => !i.is_lazy(),
            _ => false,
        })
}

/// The first condition may have effects or depend on runtime state. Leave
/// its evaluation and body untouched. A target-proven suffix can become a
/// single else block, keeping the selected import at its original position.
fn static_tail<'a>(guard: &Guard<'_>, branch: ast::StmtIf<'a>) -> Option<ast::Suite<'a>> {
    if guard.truth(branch.test()).is_some() || branch.elif_else_clauses().first()?.test().is_none()
    {
        return None;
    }
    for clause in branch.elif_else_clauses() {
        if let Some(test) = clause.test()
            && !guard.truth(test)?
        {
            continue;
        }
        return Some(clause.body());
    }
    Some(Default::default())
}

fn erase(text: &mut [u8]) {
    for byte in text {
        if !matches!(*byte, b'\r' | b'\n') {
            *byte = b' ';
        }
    }
}

/// Promote just the first logical indentation level of the chosen block.
/// Resetting columns with form feeds is the same operation used by
/// imre_ast::indentation. Do not touch continuations or literal contents.
fn promote(
    session: &Session,
    module: &SourceModule,
    bytes: &mut [u8],
    range: TextRange,
) -> Option<()> {
    let mut depth = 0usize;
    let mut first = true;
    for token in session.tokens(&module.parsed).in_range(range) {
        match token.kind() {
            TokenKind::Newline => first = true,
            TokenKind::Indent => depth += 1,
            TokenKind::Dedent => depth = depth.checked_sub(1)?,
            TokenKind::NonLogicalNewline | TokenKind::Comment => {}
            _ => {
                if first && depth == 0 {
                    let end = token.start().to_usize();
                    let start = module.source[..end].rfind('\n').map_or(0, |i| i + 1);
                    let prefix = &mut bytes[start..end];
                    if prefix.is_empty()
                        || !prefix.iter().all(|b| matches!(*b, b' ' | b'\t' | b'\x0c'))
                    {
                        return None;
                    }
                    prefix.fill(b'\x0c');
                }
                first = false;
            }
        }
    }
    Some(())
}

pub(super) fn select(
    session: &Session,
    id: ModuleId,
    module: &SourceModule,
    platform: &str,
) -> Option<(String, Vec<TextRange>)> {
    let guard = Guard {
        session,
        id,
        module,
        platform,
    };
    let mut parser = None;
    let mut expected = Vec::new();
    for stmt in module.parsed.suite() {
        if let ast::StmtKind::If(branch) = stmt.classify()
            && (import_arms(branch)
                || branch
                    .body()
                    .iter()
                    .chain(
                        branch
                            .elif_else_clauses()
                            .iter()
                            .flat_map(|part| part.body()),
                    )
                    .any(|item| {
                        matches!(
                            item.classify(),
                            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                        )
                    }))
            && let Some(selected) = guard.selected(branch)
        {
            let bytes = parser.get_or_insert_with(|| module.source.as_bytes().to_vec());
            let begin = stmt.start().to_usize();
            let end = stmt.end().to_usize();
            if let (Some(first), Some(last)) = (selected.first(), selected.last()) {
                let range = TextRange::new(first.start(), last.end());
                erase(&mut bytes[begin..range.start().to_usize()]);
                erase(&mut bytes[range.end().to_usize()..end]);
                promote(session, module, bytes, range)?;
                expected.extend(selected.iter().map(|node| node.range()));
            } else {
                erase(&mut bytes[begin..end]);
            }
        } else if let ast::StmtKind::If(branch) = stmt.classify()
            && import_arms(branch)
            && let Some(selected) = static_tail(&guard, branch)
        {
            let bytes = parser.get_or_insert_with(|| module.source.as_bytes().to_vec());
            let start = branch.elif_else_clauses().first()?.start().to_usize();
            let end = stmt.end().to_usize();
            let last = if let (Some(first), Some(last)) = (selected.first(), selected.last()) {
                let header = &mut bytes[start..first.start().to_usize()];
                erase(header);
                header.get_mut(..5)?.copy_from_slice(b"else:");
                erase(&mut bytes[last.end().to_usize()..end]);
                last.end()
            } else {
                erase(&mut bytes[start..end]);
                branch.body().last()?.end()
            };
            expected.push(TextRange::new(stmt.start(), last));
        } else {
            expected.push(stmt.range());
        }
    }
    let parser = parser?;
    if ast::helpers::any_over_body(
        module.parsed.suite(),
        |e| matches!(e.classify(), ast::ExprKind::Attribute(attr) if attr.attr().as_str() == "platform" && attr.ctx() != ast::ExprContext::Load),
    ) {
        return None;
    }
    let text = String::from_utf8(parser).ok()?;
    Some((text, expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_imports_keep_the_runtime_guard_and_target_specific_fallback() {
        let text = "import sys\nif probe():\n    from custom import Impl\nelif sys.platform == 'win32':\n    from windows import Impl\nelif sys.platform == 'darwin':\n    from apple import Impl\nelse:\n    from unix import Impl\n";
        for (os, expected) in [
            ("windows", "windows"),
            ("macos", "apple"),
            ("linux", "unix"),
        ] {
            let graph = super::super::SourceGraph::single_for_target(text, true, Some(os)).unwrap();
            let module = &graph.modules[graph.entry];
            let branch = module.parsed.suite().at(1).as_if_stmt().unwrap();
            assert_eq!(&module.source[branch.test().range()], "probe()");
            assert_eq!(
                &module.source[branch.body().at(0).range()],
                "from custom import Impl"
            );
            let [other] = branch.elif_else_clauses().as_array().unwrap();
            assert!(other.test().is_none());
            assert_eq!(
                &module.source[other.body().at(0).range()],
                format!("from {expected} import Impl")
            );
        }
    }

    #[test]
    fn select_for_the_executable_target_and_keep_the_original_source() {
        let text = "import sys as runtime\n\
                    if runtime.platform == 'win32':\n    def windows(): return 1\n\
                    elif runtime.platform.startswith('dar'):\n    def apple(): return 2\n\
                    else:\n    def other(): return 3\n";
        for (target, function) in [
            ("windows", "windows"),
            ("macos", "apple"),
            ("linux", "other"),
        ] {
            let graph =
                super::super::SourceGraph::single_for_target(text, true, Some(target)).unwrap();
            let module = &graph.modules[graph.entry];
            assert_eq!(&*module.source, text);
            let Some([ast::StmtKind::Import(_), ast::StmtKind::FunctionDef(def)]) = module
                .parsed
                .suite()
                .as_array()
                .map(|nodes| nodes.map(|n| n.classify()))
            else {
                panic!("unselected module declarations on {target}");
            };
            assert_eq!(def.name().as_str(), function);
            assert_eq!(&module.source[def.name().range()], function);
        }
        assert_eq!(name(Some("unknown")), None);
    }
}
