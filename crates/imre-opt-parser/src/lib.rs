//! Python parsing for traceback carets.
//!
//! An optional runtime part: on WebAssembly the runtime reaches
//! `IMRE_OPT_PARSER` through a weak reference, so Ruff's parser (about
//! 350 KB of code) is linked only when the compiler forces the symbol for a
//! program that formats tracebacks itself (`traceback`). Without it, an
//! uncaught exception's traceback omits the call anchor of a multi-line call;
//! everything else in the traceback is unchanged. Native builds reference it
//! directly.

use ruff_text_size::{Ranged, TextRange, TextSize};

/// Entry points into the parser.
pub struct Parser {
    /// For a call that spans `range` of `source`: where its argument list
    /// opens, and whether the statement's first call is hidden from carets.
    pub call_anchor: fn(&str, TextRange) -> Option<(TextSize, bool)>,
}

/// Use the displayed statement for both decisions when it is complete. A frame
/// can also start or end inside an enclosing expression on another line.
fn call_anchor(source: &str, range: TextRange) -> Option<(TextSize, bool)> {
    let prefix = &source[..range.start().to_usize()];
    if !prefix.trim().is_empty() {
        let statement = source.trim_start();
        let indent = TextSize::try_from(source.len() - statement.len()).ok()?;
        if let Ok(parsed) = ruff_python_parser::parse_module(statement) {
            let target = range - indent;
            let mut opener = None;
            ruff_python_ast::helpers::any_over_body(parsed.suite(), |expr| {
                if expr.range() == target {
                    opener = expr.as_call_expr().map(|call| call.arguments.start());
                }
                opener.is_some()
            });
            if let Some(opener) = opener {
                let hidden = parsed
                    .suite()
                    .first()
                    .and_then(imre_ast::unhighlighted_call);
                return Some((opener + indent, hidden == Some(target)));
            }
        }
    }
    let parsed = ruff_python_parser::parse_parenthesized_expression_range(source, range).ok()?;
    let call = parsed.expr().as_call_expr()?;
    (call.range() == range).then(|| (call.arguments.start(), false))
}

/// The symbol the runtime references (weakly on WebAssembly).
#[unsafe(no_mangle)]
pub static IMRE_OPT_PARSER: Parser = Parser { call_anchor };
