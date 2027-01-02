//! A cold, ordered side table. No source directives between actions.
//! Keep helper code, padding, declarations and prologues out of the
//! nearest operation. A location which LLVM discards must stay unknown.
use super::*;
use std::ops::Range;

pub(super) struct Origin {
    pub bytes: Range<usize>,
    pub f: Func,
    pub b: BlockId,
    pub value: Option<Value>,
}

fn modules(program: &Program) -> Vec<&str> {
    let mut names = vec!["__main__"; program.files.len()];
    for (&symbol, module) in &program.modules {
        if module.init != Program::ENTRY {
            names[module.file.index()] = program.name(symbol);
        }
    }
    names
}

/// Join the exact emitted symbol. Several versions may share a source.
pub fn function_map(p: &Plan<'_>) -> String {
    let mut map = String::from("symbol\tmodule\tqualname\tline\n");
    let names = modules(p.program);
    let mut locations = p.program.diagnostics();
    for f in functions(p) {
        let fun = p.program.function(f);
        let start = fun
            .body
            .values()
            .map(|v| fun.body.span(v).start)
            .min()
            .unwrap_or(0);
        let (line, _) = locations
            .position(fun.file, start)
            .expect("verified source");
        writeln!(
            map,
            "{}\t{}\t{}\t{line}",
            name(f),
            names[fun.file.index()],
            p.program.name(fun.name)
        )
        .unwrap();
    }
    map
}

/// Both byte and line intervals are half open. Python display columns
/// count Unicode scalars. The generated C line table is one-based.
pub(super) fn render(p: &Plan<'_>, c: &str, rows: Vec<Origin>) -> String {
    let mut map = String::from(
        "first\tlimit\tsymbol\tblock\tvalue\tmodule\tqualname\tline\tcolumn\tstart\tend\top\taction\tlayout\tallocation\n",
    );
    let names = modules(p.program);
    let mut locations = p.program.diagnostics();
    let mut offset = 0;
    let mut line = 1;
    for Origin { bytes, f, b, value } in rows {
        let mut advance = |target| {
            debug_assert_eq!(c.as_bytes().get(target - 1), Some(&b'\n'));
            line += c.as_bytes()[offset..target]
                .iter()
                .filter(|&&c| c == b'\n')
                .count();
            offset = target;
            line
        };
        let first = advance(bytes.start);
        let limit = advance(bytes.end);
        let fun = p.program.function(f);
        let body = &fun.body;
        let span = value.map_or_else(|| body.end_span(b), |v| body.span(v));
        let (row, col) = locations
            .position(fun.file, span.start)
            .expect("verified source");
        let id = value.map_or_else(|| "-".to_owned(), local);
        write!(
            map,
            "{first}\t{limit}\t{}\t{}\t{id}\t{}\t{}\t{row}\t{col}\t{}\t{}\t",
            name(f),
            b.index(),
            names[fun.file.index()],
            p.program.name(fun.name),
            span.start,
            span.end
        )
        .unwrap();
        if let Some(v) = value {
            let inst = p.body(f).inst(v);
            writeln!(
                map,
                "{:?}\t{:?}\t{:?}\t{:?}",
                body.op(v),
                inst.action,
                p.types.get(inst.ty),
                inst.allocation
            )
            .unwrap();
        } else {
            writeln!(map, "{:?}\tTerm\t-\t-", body.term(b)).unwrap();
        }
    }
    map
}
