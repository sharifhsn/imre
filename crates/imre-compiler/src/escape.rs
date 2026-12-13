//! Escape analysis and scalar replacement over the checked typed IR.
//!
//! Two transforms expose private tuple aggregates to the existing tuple
//! scalarizer (`crate::tuples`), which then removes every tuple local whose
//! identity never escapes:
//! - [`returns`]: tuple-returning functions whose callers immediately unpack
//!   get a multi-value clone (field 0 returned, fields 1.. in return slots);
//! - [`columns`]: private lists of tuples become parallel per-field lists,
//!   including across calls to read/append-only callees (column clones).
//!
//! The design and soundness argument live in each module and in
//! `.hill-climb/scratch/escape-analysis.md`. `IMRE_ESCAPE_STATS=1` prints
//! per-program counts to stderr; `IMRE_ESCAPE_DUMP=1` prints the IR.
//! `IMRE_ESCAPE=0` disables both transforms (for A/B timing and profiles
//! with a single compiler binary); the stats line then reports `disabled`.

mod columns;
mod dump;
mod returns;

use crate::ir::{Module, Type};

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Debug hook: print the module when `IMRE_ESCAPE_DUMP` is set.
pub(crate) fn dump(module: &Module, stage: &str) {
    if flag("IMRE_ESCAPE_DUMP") {
        dump::module(module, stage);
    }
}

/// Sites whose tuple local the tuple scalarizer should remove afterwards.
pub(crate) struct Pending {
    producers: usize,
    families: usize,
    column_clones: usize,
    sites: Vec<(Option<usize>, usize)>,
    disabled: bool,
}

/// Run before `crate::tuples::scalarize`; pass the result to [`report`] after it.
pub(crate) fn run(module: &mut Module) -> Pending {
    if std::env::var_os("IMRE_ESCAPE").is_some_and(|v| v == "0") {
        return Pending {
            producers: 0,
            families: 0,
            column_clones: 0,
            sites: Vec::new(),
            disabled: true,
        };
    }
    let columns = columns::split(module);
    let split = returns::split(module);
    let producers = split.clones.iter().flatten().count();
    let sites = returns::rewrite_sites(module, &split);
    Pending {
        producers,
        families: columns.families,
        column_clones: columns.clones,
        sites,
        disabled: false,
    }
}

/// Print `IMRE_ESCAPE_STATS` counts once tuple scalarization has run.
pub(crate) fn report(module: &Module, pending: Pending) {
    if !flag("IMRE_ESCAPE_STATS") {
        return;
    }
    if pending.disabled {
        eprintln!("imre escape: disabled");
        return;
    }
    let scalarized = pending
        .sites
        .iter()
        .filter(|(owner, slot)| {
            let function = owner.map_or(&module.entry, |id| &module.functions[id]);
            function.locals[*slot] == Type::None
        })
        .count();
    eprintln!(
        "imre escape: list-of-tuple families split into columns={} tuple-return producers split={} call sites rewritten={} call-site tuples scalarized={} column clones={}",
        pending.families,
        pending.producers,
        pending.sites.len(),
        scalarized,
        pending.column_clones
    );
}
