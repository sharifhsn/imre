//! Run-once module initializers.
//!
//! A guarded module starts at whichever import statement executes first. Its
//! start function tests a flag, runs the module's initializer segments in order
//! and starts, between two segments, the modules that the import at that
//! boundary loaded. The flag is set before the segments run, so an import of a
//! module that is still starting returns as it does in Python, and is cleared
//! again if the initializer raises.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use super::module_values::{InitializationOrder, ModuleValues};
use crate::ir::{self, Builtin, Expr, ExprKind, Statement, Type};
use crate::modules::{DefinitionId, ModuleId, SourceGraph};

#[derive(Default)]
pub(super) struct Starts {
    /// The start function of each guarded module that has an initializer.
    functions: BTreeMap<ModuleId, usize>,
    /// The module each start function starts.
    modules: HashMap<usize, ModuleId>,
    flags: HashSet<usize>,
    /// The module values each initializer segment reserved.
    slots: Vec<(Range<usize>, ModuleId)>,
    /// Where start-up reaches each guarded module's first segment.
    first: HashMap<usize, ModuleId>,
    guarded: HashSet<usize>,
}

/// The parallel per-function tables of the program being assembled.
pub(super) struct Tables<'a> {
    pub functions: &'a mut Vec<ir::Function>,
    pub owners: &'a mut Vec<ModuleId>,
    pub source_frames: &'a mut Vec<bool>,
    pub call_graph: &'a mut Vec<HashSet<usize>>,
    pub binding_reads: &'a mut Vec<HashSet<DefinitionId>>,
}

fn call(function: usize) -> Statement {
    Statement::Expr(Expr {
        ty: Type::None,
        kind: ExprKind::Call(function, ir::CallArgs::positional(Vec::new())),
    })
}

impl Starts {
    /// Append a start function for every guarded module and point each import
    /// site at it.
    pub(super) fn place(
        graph: &SourceGraph,
        globals: &ModuleValues,
        initializers: Range<usize>,
        order: &[InitializationOrder],
        tables: Tables<'_>,
        entry: &mut ir::Function,
    ) -> Self {
        let mut starts = Self {
            slots: order
                .iter()
                .map(|order| (order.slots.clone(), order.module))
                .collect(),
            ..Self::default()
        };
        let mut segments: BTreeMap<ModuleId, Vec<usize>> = BTreeMap::new();
        for (index, order) in order.iter().enumerate() {
            if graph.is_guarded(order.module) {
                segments.entry(order.module).or_default().push(index);
                starts.guarded.insert(initializers.start + index);
            }
        }
        for (next, (&module, indexes)) in segments.iter().enumerate() {
            let function = tables.functions.len() + next;
            starts.functions.insert(module, function);
            starts.modules.insert(function, module);
            starts.first.insert(initializers.start + indexes[0], module);
        }
        for (&module, indexes) in &segments {
            let flag = globals.reserve(Type::Bool);
            starts.flags.insert(flag);
            let mut run = Vec::new();
            for (position, &index) in indexes.iter().enumerate() {
                run.push(call(initializers.start + index));
                // The import that ended this segment loaded these modules.
                let Some(&end) = indexes.get(position + 1) else {
                    break;
                };
                run.extend((index + 1..end).filter_map(|between| {
                    let loaded = order[between].module;
                    // An import inside control flow starts its module where it runs.
                    (segments.get(&loaded)?[0] == between && !graph.starts_at_site(module, loaded))
                        .then(|| call(starts.functions[&loaded]))
                }));
            }
            let calls = run
                .iter()
                .map(|statement| match statement {
                    Statement::Expr(Expr {
                        kind: ExprKind::Call(function, _),
                        ..
                    }) => *function,
                    _ => unreachable!("a start function only calls"),
                })
                .collect();
            run.push(Statement::Assign(0, Expr::boolean(true)));
            let started = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::GlobalGet(flag), vec![]),
            };
            let completed = Expr {
                ty: Type::Bool,
                kind: ExprKind::Local(0),
            };
            tables.functions.push(ir::Function {
                params: Vec::new(),
                returns: Type::None,
                locals: vec![Type::Bool],
                body: vec![
                    Statement::If(started, vec![Statement::Return(Expr::none())], Vec::new()),
                    Statement::store_global(flag, Expr::boolean(true)),
                    Statement::Assign(0, Expr::boolean(false)),
                    Statement::Try {
                        body: run,
                        handlers: Vec::new(),
                        orelse: Vec::new(),
                        // Python forgets a module whose initializer raised.
                        finalbody: vec![Statement::If(
                            completed,
                            Vec::new(),
                            vec![Statement::store_global(flag, Expr::boolean(false))],
                        )],
                    },
                ],
            });
            tables.owners.push(module);
            tables.source_frames.push(false);
            tables.call_graph.push(calls);
            tables.binding_reads.push(HashSet::new());
        }
        let replace = |body: &mut [Statement], calls: Option<&mut HashSet<usize>>| {
            let mut called = Vec::new();
            ir::walk_expressions_mut(body, &mut |value| {
                let ExprKind::Builtin(Builtin::StartModule(module), _) = &value.kind else {
                    return;
                };
                // A module without an initializer has nothing to run.
                value.kind = match starts.functions.get(module) {
                    Some(&function) => {
                        called.push(function);
                        ExprKind::Call(function, ir::CallArgs::positional(Vec::new()))
                    }
                    None => ExprKind::None,
                };
            });
            if let Some(calls) = calls {
                calls.extend(called);
            }
        };
        assert_eq!(tables.functions.len(), tables.call_graph.len());
        for (function, calls) in tables.functions.iter_mut().zip(tables.call_graph.iter_mut()) {
            replace(&mut function.body, Some(calls));
        }
        replace(&mut entry.body, None);
        starts
    }

    /// What start-up does where the static order reaches this initializer segment:
    /// `Some(None)` skips it, because its module's start function runs it.
    pub(super) fn startup(&self, graph: &SourceGraph, initializer: usize) -> Option<Option<usize>> {
        if !self.guarded.contains(&initializer) {
            return None;
        }
        Some(
            self.first
                .get(&initializer)
                .filter(|&&module| !graph.starts_locally(module))
                .map(|module| self.functions[module]),
        )
    }

    /// The module this function starts, if it is a start function.
    pub(super) fn started_by(&self, function: usize) -> Option<ModuleId> {
        self.modules.get(&function).copied()
    }

    /// A value that a started module's own initializer stores, or a start flag.
    pub(super) fn stores(&self, slot: usize, started: &impl Fn(ModuleId) -> bool) -> bool {
        self.flags.contains(&slot)
            || self
                .slots
                .iter()
                .any(|(slots, module)| slots.contains(&slot) && started(*module))
    }
}
