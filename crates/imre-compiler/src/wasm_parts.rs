//! Optional runtime parts a WebAssembly program needs linked.
//!
//! Large tables and code that most programs never use live in their own
//! crates (`imre-opt-*`). The wasm32 runtime refers to each part only weakly
//! (`crate::optional` in imre-runtime), so a part is linked only when the
//! build forces its symbol with `-Wl,--undefined=SYMBOL` (a form both
//! wasm-ld and wasm-component-ld accept). This module decides that
//! from the program's sources: its imports and its string literals.
//! The decision is conservative but not complete. An encoding name built at
//! run time, or an error handler set from the environment, can name a part
//! the sources never mention; that use then raises (LookupError for a codec)
//! instead of succeeding. Pass `-C link-arg=-Wl,--undefined=IMRE_OPT_<PART>` to link
//! a part regardless.

use std::collections::BTreeSet;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{Expr, Stmt};

/// `(part name, symbol, what needs it)`.
pub(crate) const PARTS: &[(&str, &str, &str)] = &[
    ("names", "IMRE_OPT_NAMES", "the `namereplace` error handler"),
    (
        "cjk",
        "IMRE_OPT_CJK",
        "the Shift JIS, EUC-JP and Big5 codecs",
    ),
    (
        "normalization",
        "IMRE_OPT_NORMALIZATION",
        "unicodedata.normalize and the IDNA codec",
    ),
    (
        "parser",
        "IMRE_OPT_PARSER",
        "multi-line call anchors in tracebacks",
    ),
];

/// Codec names (after lowercasing and `-`/space to `_`) served by the CJK tables.
const CJK_CODECS: &[&str] = &[
    "shift_jis",
    "shiftjis",
    "s_jis",
    "sjis",
    "csshiftjis",
    "x_mac_japanese",
    "euc_jp",
    "eucjp",
    "ujis",
    "u_jis",
    "big5",
    "big5_tw",
    "csbig5",
    "x_mac_trad_chinese",
];

/// Modules whose use can encode a host name with IDNA, or normalize text.
const NORMALIZING_MODULES: &[&str] = &[
    "unicodedata",
    "socket",
    "http",
    "urllib",
    "asyncio",
    "ftplib",
    "smtplib",
    "imaplib",
    "poplib",
    "xmlrpc",
    "encodings",
];

/// Modules that format tracebacks into program output.
const TRACEBACK_MODULES: &[&str] = &["traceback", "logging", "unittest", "doctest", "pdb", "code"];

/// The part names one source file needs.
pub(crate) fn needed(source: &str) -> BTreeSet<&'static str> {
    let mut finder = Finder::default();
    if let Ok(parsed) = ruff_python_parser::parse_module(source) {
        finder.visit_body(&parsed.syntax().body);
    }
    finder.parts
}

/// The `--undefined` linker arguments for the parts `sources` need.
pub(crate) fn link_args<'a>(sources: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut parts = BTreeSet::new();
    for source in sources {
        parts.extend(needed(source));
    }
    PARTS
        .iter()
        .filter(|(name, _, _)| parts.contains(name))
        .map(|(_, symbol, _)| format!("-Wl,--undefined={symbol}"))
        .collect()
}

#[derive(Default)]
struct Finder {
    parts: BTreeSet<&'static str>,
}

impl Finder {
    fn module(&mut self, module: &str) {
        let top = module.split('.').next().unwrap_or(module);
        if NORMALIZING_MODULES.contains(&top) {
            self.parts.insert("normalization");
        }
        if TRACEBACK_MODULES.contains(&top) {
            self.parts.insert("parser");
        }
        if let Some(name) = module.strip_prefix("encodings.") {
            self.literal(name);
        }
    }

    fn literal(&mut self, text: &str) {
        if text.len() > 40 {
            return;
        }
        let key = text.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        if key == "namereplace" {
            self.parts.insert("names");
        } else if CJK_CODECS.contains(&key.as_str()) {
            self.parts.insert("cjk");
        } else if key == "idna" {
            self.parts.insert("normalization");
        }
    }
}

impl<'a> Visitor<'a> for Finder {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Import(import) => {
                for alias in &import.names {
                    self.module(alias.name.as_str());
                }
            }
            Stmt::ImportFrom(import) if import.level == 0 => {
                if let Some(module) = &import.module {
                    self.module(module.as_str());
                    for alias in &import.names {
                        self.module(&format!("{}.{}", module.as_str(), alias.name.as_str()));
                    }
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::StringLiteral(literal) = expr {
            self.literal(literal.value.to_str());
        }
        walk_expr(self, expr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(source: &str) -> Vec<&'static str> {
        needed(source).into_iter().collect()
    }

    #[test]
    fn plain_programs_need_no_parts() {
        assert!(parts("print('hello')\nx = 'utf-8'\n").is_empty());
    }

    #[test]
    fn literals_and_imports_select_parts() {
        assert_eq!(parts("s.encode('ascii', 'namereplace')\n"), ["names"]);
        assert_eq!(parts("open(p, encoding='Shift-JIS')\n"), ["cjk"]);
        assert_eq!(parts("b.decode('idna')\n"), ["normalization"]);
        assert_eq!(parts("import unicodedata\n"), ["normalization"]);
        assert_eq!(
            parts("from http.client import HTTPConnection\n"),
            ["normalization"]
        );
        assert_eq!(parts("import traceback\n"), ["parser"]);
        assert_eq!(
            parts("from encodings import big5\n"),
            ["cjk", "normalization"]
        );
    }

    #[test]
    fn link_args_name_symbols() {
        let normalize = "from unicodedata import normalize as norm\nprint(norm('NFC', s))\n";
        assert_eq!(
            link_args([normalize]),
            ["-Wl,--undefined=IMRE_OPT_NORMALIZATION"]
        );
        assert_eq!(
            link_args([normalize, "print(s.encode('ascii', 'namereplace'))\n"]),
            [
                "-Wl,--undefined=IMRE_OPT_NAMES",
                "-Wl,--undefined=IMRE_OPT_NORMALIZATION"
            ]
        );
        assert_eq!(
            link_args(["import traceback\n'sjis'\n"]),
            [
                "-Wl,--undefined=IMRE_OPT_CJK",
                "-Wl,--undefined=IMRE_OPT_PARSER"
            ]
        );
    }
}
