//! Native compiler driver. Inspection does not certify native support.
#![forbid(unsafe_code)]

use imre_frontend::{Discovery, Session};
use imre_ir::{self as ir, Op, Program};
use std::{env, process::ExitCode, time::Instant};

mod native;
mod survey;

const HELP: &str = "Usage: imre inspect FILE [--dump]
       imre survey FILE [-C int-overflow=python|wrap64]
       imre analyze|plan FILE [--dump] [-C int-overflow=python|wrap64]
       imre check|build|run FILE [options] [-- PROGRAM_ARGS...]

Options:
  -I DIR                         Append a Python source search root (repeatable)
  --stdlib DIR                   Python 3.14 standard-library source root
  -C int-overflow=python|wrap64  Use Python integers (default) or signed wrapping words
  -o FILE                        Output executable for build
  --opt-level 0|1|2|3|s|z        Clang optimization level (default 3)
  --plain-native                 Disable native optimization
  --clang PATH                   Clang executable
  --cache-dir DIR                Reuse native objects in a trusted local directory
  --no-cache                     Disable object reuse, including IMRE_CACHE_DIR
  --emit-c PATH                  Save the physical program as C
  --emit-llvm PATH               Save optimized LLVM IR
  --ubsan                        Trap undefined behavior
  --line-tables                  Emit optimized line tables. IMRE_STAGES saves sources.tsv
  --profile                      Also preserve frame pointers for profiling
  --reachable-only               Select the entry and reachable functions (default)
  --quiet                        Suppress successful build messages";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some(command @ ("check" | "build" | "run")) => native::drive(command, args),
        Some("-V" | "--version") => {
            println!("imre {} (rewrite)", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("-h" | "--help") => {
            println!("{HELP}");
            Ok(())
        }
        Some(command @ ("inspect" | "analyze" | "plan" | "survey")) => {
            let path = args.next().ok_or(HELP)?;
            let mut policy = ir::Policy::default();
            let mut dump = false;
            let mut roots = Vec::new();
            let mut stdlib = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--dump" => dump = true,
                    "-I" => roots.push(args.next().ok_or(HELP)?),
                    "--stdlib" => stdlib = Some(args.next().ok_or(HELP)?),
                    "-C" => policy = args.next().ok_or(HELP)?.parse()?,
                    _ => return Err(HELP.into()),
                }
            }
            if command == "inspect" {
                let program = project(&path, roots, stdlib.as_deref())?.compile_path(&path)?;
                let p = verify(program)?;
                inspect(&p, dump);
                return Ok(());
            }
            let (p, a) = compile(
                &path,
                roots,
                stdlib.as_deref(),
                policy,
                command != "analyze",
            )?;
            if command == "survey" {
                if dump {
                    return Err(
                        "survey produces a compact JSON report and does not accept --dump".into(),
                    );
                }
                return survey::run(&p, &a);
            }
            report(&p, &a, dump && command == "analyze");
            if !a.issues.is_empty() {
                return Err(format!("{} unresolved analysis sites", a.issues.len()));
            }
            if command == "plan" {
                let p = imre_layout::lower(&p, &a).map_err(|e| p.display(&e))?;
                layout(&p, dump);
            }
            Ok(())
        }
        _ => Err(HELP.into()),
    }
}

fn project(path: &str, mut roots: Vec<String>, stdlib: Option<&str>) -> Result<Session, String> {
    let parent = std::path::Path::new(path)
        .parent()
        .and_then(|p| p.to_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(".");
    roots.insert(0, parent.into());
    Session::project(&roots, stdlib)
}

fn verify(p: Program) -> Result<ir::VerifiedProgram, String> {
    ir::VerifiedProgram::new(p).map_err(|err| format!("invalid semantic SSA: {err}"))
}

fn compile(
    path: &str,
    roots: Vec<String>,
    stdlib: Option<&str>,
    policy: ir::Policy,
    optimize: bool,
) -> Result<(ir::VerifiedProgram, imre_analysis::Analysis), String> {
    let start = Instant::now();
    let mut session = project(path, roots, stdlib)?;
    let mut frontend = start.elapsed();
    let mut verification = std::time::Duration::ZERO;
    let mut analysis = std::time::Duration::ZERO;
    let mut active = std::collections::BTreeSet::new();
    let eager = env::var_os("IMRE_EAGER_SOURCES").is_some();
    let mut expansions = 0;
    loop {
        let mode = if eager {
            Discovery::All
        } else {
            Discovery::Demand(&active)
        };
        let t = Instant::now();
        let raw = session.discover_path(path, mode)?;
        frontend += t.elapsed();
        let t = Instant::now();
        let mut p = verify(raw)?;
        verification += t.elapsed();
        let t = Instant::now();
        let a = solve(&mut p, policy, optimize)?;
        analysis += t.elapsed();
        if a.required_modules.is_empty() {
            if env::var_os("IMRE_TIMINGS").is_some() {
                eprintln!(
                    "frontend_us={} verify_us={} analysis_us={} expansions={} deferred={}",
                    frontend.as_micros(),
                    verification.as_micros(),
                    analysis.as_micros(),
                    expansions,
                    p.deferred.len()
                );
            }
            return Ok((p, a));
        }
        // Grow monotonically within one Salsa snapshot. Discard every
        // provisional assumption (including module and alias facts).
        // Opening one edge must not expose syntax errors in unrelated
        // functions' imports.
        let old = active.len();
        active.extend(a.required_modules.iter().map(|&n| p.name(n).to_owned()));
        if active.len() == old {
            return Err("source graph incomplete after expansion".into());
        }
        expansions += 1;
    }
}

fn inspect(p: &Program, dump: bool) {
    let mut locations = p.diagnostics();
    if dump {
        for (name, m) in &p.modules {
            println!(
                "module {} {:?} {:?} {}",
                p.name(*name),
                m.file,
                m.init,
                p.files[m.file.index()].name
            );
        }
    }
    let mut blocks = 0;
    let mut values = 0;
    let mut unsupported = 0;
    for (i, fun) in p.functions.iter().enumerate() {
        let body = &fun.body;
        blocks += body.blocks().len();
        values += body.values().len();
        if dump {
            println!("fn {i} {}", p.name(fun.name));
        }
        for b in body.blocks() {
            if dump {
                println!("  {b:?} {:?}", body.params(b));
            }
            for &v in body.ops(b) {
                let op = body.op(v);
                if let Op::Unsupported(reason) = op {
                    unsupported += 1;
                    let issue = p.at(
                        ir::Func::at(i),
                        v,
                        format!("pending {} in {}", p.name(reason), p.name(fun.name)),
                    );
                    println!("{}", locations.display(&issue));
                }
                if dump {
                    let sym = op
                        .symbol()
                        .map(|s| format!(" {:?}", p.name(s)))
                        .unwrap_or_default();
                    println!(
                        "    {v:?} = {op:?}{sym} {:?} {:?} {:?}",
                        body.args(v),
                        body.inst(v).unwind,
                        body.span(v)
                    );
                }
            }
            if dump {
                println!("    {:?}", body.term(b));
                for e in body.outgoing(b) {
                    println!("    {e:?} -> {:?} {:?}", body.target(e), body.inputs(e));
                }
            }
        }
    }
    println!(
        "semantic functions={} classes={} blocks={blocks} values={values} pending={unsupported}",
        p.functions.len(),
        p.classes.len()
    );
}

fn report(p: &Program, a: &imre_analysis::Analysis, dump: bool) {
    if dump {
        for (version, definition) in p.versions.iter() {
            println!("version {} of {}", version.index(), definition.index());
        }
    }
    let mut live = 0;
    let mut calls = 0;
    let mut blocks = 0;
    for (i, f) in a.frames.iter().enumerate() {
        if !f.reachable() {
            continue;
        }
        live += 1;
        calls += f.calls.len();
        blocks += f.blocks.iter().filter(|&&b| b).count();
        let fun = &p.functions[i];
        if dump {
            println!("fn {i} {} -> {:?}", p.name(fun.name), f.result);
            for (at, targets) in &f.resumes {
                println!("  {at:?} resumes {targets:?}");
            }
            for b in fun.body.blocks().filter(|&b| f.live(b)) {
                println!("  {b:?}");
                for &v in fun.body.params(b).iter().chain(fun.body.ops(b)) {
                    println!(
                        "    {v:?} {:?} {:?} -> {:?}",
                        fun.body.op(v),
                        fun.body.args(v),
                        f.fact(v)
                    );
                }
            }
            println!("  effects {:?}", f.effects);
        }
    }
    if dump {
        for (key, value) in &a.memory {
            println!("  {key:?} = {value:?}");
        }
    }
    let mut locations = p.diagnostics();
    for issue in &a.issues {
        eprintln!("{}", locations.display(issue));
    }
    println!(
        "analysis {} live={live}/{} blocks={blocks} calls={calls} slots={} issues={} {:?}",
        a.policy.fingerprint(),
        a.frames.len(),
        a.memory.len(),
        a.issues.len(),
        a.stats
    );
}

fn layout(p: &imre_layout::Plan<'_>, dump: bool) {
    use imre_layout::{Action, NumberPath, Ty};
    let (mut words, mut wide, mut raw, mut checked) = (0, 0, 0, 0);
    if dump {
        for (id, ty) in p.types.rows() {
            println!("{id:?} {ty:?}");
        }
        for (&f, g) in &p.generators {
            let fun = p.program.function(f);
            println!("generator {f:?} {} {g:?}", p.program.name(fun.name));
            println!("  state 0 {:?}", fun.body.params(ir::Body::ENTRY));
            for (i, point) in p.analysis.frame(f).suspensions.iter().enumerate() {
                println!("  state {} {:?} {:?}", i + 1, point.block, point.saved);
            }
        }
        for (site, choice) in &p.store_choices {
            println!("conditional {site:?} {choice:?}");
        }
        for (site, reuse) in &p.reuse {
            println!("reuse {site:?} {reuse:?}");
        }
        for (class, region) in &p.regions {
            println!("region {class:?} {region:?}");
        }
        for (root, exposure) in &p.analysis.exposure {
            println!(
                "lifetime {root:?} {exposure:?} buffer={:?}",
                p.buffers.get(root)
            );
        }
        for (slot, ty) in &p.slots {
            let presence = if p.needs_flag(*slot) {
                "tracked"
            } else {
                "proven"
            };
            println!("{slot:?} = {ty:?} presence={presence}");
        }
    }
    for (i, body) in p.bodies.iter().enumerate() {
        let Some(body) = body else {
            continue;
        };
        if dump {
            println!(
                "fn {} {:?}",
                p.program.name(p.program.functions[i].name),
                body.result
            );
        }
        for (v, inst) in body.values.iter().enumerate() {
            let Some(inst) = inst else {
                continue;
            };
            if inst.ty == Ty::WORD {
                words += 1;
            }
            if inst.ty == Ty::INTEGER {
                wide += 1;
            }
            match inst.action {
                Action::Binary(_, NumberPath::Word | NumberPath::UnsignedDivision) => raw += 1,
                Action::Binary(_, NumberPath::Checked) => checked += 1,
                _ => (),
            }
            if dump {
                println!(" {v} {inst:?}");
            }
        }
    }
    println!("layout words={words} arbitrary={wide} binary_word={raw} binary_checked={checked}");
}

fn solve(
    p: &mut ir::VerifiedProgram,
    policy: ir::Policy,
    optimize: bool,
) -> Result<imre_analysis::Analysis, String> {
    let (a, changes) = if optimize {
        imre_opt::optimize(p, policy)?
    } else {
        imre_opt::specialize(p, policy, None)?
    };
    if env::var_os("IMRE_TIMINGS").is_some() {
        eprintln!("specialize {changes:?}");
    }
    Ok(a)
}
