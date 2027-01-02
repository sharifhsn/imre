//! Aggregate the live semantic program in one pass. In particular a
//! function with no local obstacle is not a successful native lowering.
//! Layout and verification are still all-or-nothing for a closed program.
use imre_analysis::{Analysis, Choices, Kind};
use imre_ir::{File, Func, Op, Program};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Module {
    functions: usize,
    clear: usize,
    issues: usize,
    unresolved: usize,
    unbounded: usize,
}

fn operation(op: Op) -> String {
    format!("{op:?}")
        .split(['(', ' '])
        .next()
        .unwrap()
        .to_string()
}

pub(super) fn run(p: &Program, a: &Analysis) -> Result<(), String> {
    let mut modules = BTreeMap::<File, Module>::new();
    let mut blocked = BTreeSet::new();
    let mut obstacles = BTreeMap::new();
    let mut unsupported = BTreeMap::new();
    let mut missing = BTreeMap::new();
    let mut native = BTreeSet::new();
    let mut native_members = BTreeMap::new();
    let native_files: BTreeSet<_> = p
        .classes
        .iter()
        .filter(|c| c.native.is_some())
        .map(|c| c.file)
        .collect();
    let provider = |n| {
        p.modules
            .get(&n)
            .is_none_or(|m| native_files.contains(&m.file))
    };

    for (site, issue) in a.diagnostics() {
        blocked.insert(site.function);
        let function = p.function(site.function);
        modules.entry(function.file).or_default().issues += 1;
        let op = function.body.op(site.value);
        *obstacles.entry(operation(op)).or_insert(0_usize) += 1;
        if let Some(name) = issue.message.strip_prefix("unresolved import ") {
            *missing.entry(name).or_insert(0_usize) += 1;
        }
    }

    let mut values = 0;
    let mut blocks = 0;
    let mut calls = 0;
    for (index, fr) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let id = Func::at(index);
        let fun = p.function(id);
        let m = modules.entry(fun.file).or_default();
        m.functions += 1;
        let mut clear = !blocked.contains(&id);
        calls += fr.calls.len();
        let body = &fun.body;
        for b in body.blocks().filter(|&b| fr.live(b)) {
            blocks += 1;
            for &v in body.params(b).iter().chain(body.ops(b)) {
                values += 1;
                let fact = fr.fact(v);
                let unresolved = fact.bottom();
                let unbounded = fact.kinds == Choices::Unknown;
                m.unresolved += usize::from(unresolved);
                m.unbounded += usize::from(unbounded);
                clear &= !unresolved && !unbounded;
                match body.op(v) {
                    Op::Unsupported(s) => {
                        *unsupported.entry(p.name(s)).or_insert(0_usize) += 1;
                        clear = false;
                    }
                    Op::Import(_) | Op::ImportChild(_) => {
                        if let Some(Kind::Module(n)) = fact.kind()
                            && provider(n)
                        {
                            native.insert(p.name(n));
                        }
                    }
                    Op::Get(key) | Op::From(key) => {
                        if let Some(Kind::Module(n)) = fr.fact(body.args(v)[0]).kind()
                            && provider(n)
                        {
                            let counts = native_members
                                .entry(p.name(n))
                                .or_insert_with(|| [BTreeSet::new(), BTreeSet::new()]);
                            counts[usize::from(unresolved || unbounded)].insert(p.name(key));
                        }
                    }
                    _ => {}
                }
            }
        }
        m.clear += usize::from(clear);
    }

    let mut local = 0;
    let mut total = 0;
    let mut unresolved = 0;
    let mut unbounded = 0;
    let mut clear_modules = 0;
    let mut rows = BTreeMap::new();
    for (&n, module) in &p.modules {
        let Some(m) = modules.get(&module.file) else {
            continue;
        };
        local += m.clear;
        total += m.functions;
        unresolved += m.unresolved;
        unbounded += m.unbounded;
        clear_modules += usize::from(m.clear == m.functions);
        rows.insert(
            p.name(n),
            [m.functions, m.clear, m.issues, m.unresolved, m.unbounded],
        );
    }
    let mut lowered = 0;
    let failure = match imre_layout::lower(p, a) {
        Ok(plan) => {
            lowered = plan.bodies.iter().flatten().count();
            None
        }
        Err(issue) => Some(issue.message),
    };
    let result = json!({
        "schema": 1,
        "policy": a.policy.fingerprint(),
        "modules": {"discovered": p.modules.len(), "live": modules.len(), "locally_clear": clear_modules},
        "functions": {"discovered": p.functions.len(), "live": total, "locally_clear": local, "verified_physical": lowered},
        "blocks": blocks, "calls": calls, "values": values,
        "unresolved": unresolved, "unbounded": unbounded,
        "issues": a.issues.len(), "issues_by_op": obstacles, "unsupported": unsupported,
        "unresolved_imports": missing, "native_imports": native,
        "native_members": native_members,
        "module_columns": ["live", "locally_clear", "issues", "unresolved", "unbounded"],
        "by_module": rows, "first_blocker": failure,
    });
    println!("{result}");
    // A successful survey reports even a failed solve. Keep this separate
    // from check, plan and build, all of which reject unresolved programs.
    Ok(())
}
