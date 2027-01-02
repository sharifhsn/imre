//! Resolve implementation files against a single immutable Salsa snapshot.
//! Discovery is separate from execution. Only an import instruction in a
//! reachable block can activate a module initializer.
use super::{Database, ENTRY, lower, providers::Provider, range};
use imre_ir::{
    BlockId, Builder, File, Func, Function, Module, Op, Problem, Program, Source, Span, Symbol,
    Term,
};
use ruff_db::files::File as Input;
use std::collections::HashSet;
use ty_module_resolver::resolve_real_module_confident;
use ty_python_core::{ProgramFile, program::ProgramSettings};

struct Unit<'db> {
    name: Symbol,
    input: Option<ProgramFile<'db>>,
    origin: Option<ty_module_resolver::Module<'db>>,
}

pub(super) fn compile(
    db: &Database,
    settings: &ProgramSettings,
    file: Input,
    source: Option<Source>,
    p: &mut Program,
    discovery: super::Discovery<'_>,
) -> Result<(), Problem> {
    let owner = ty_python_core::Program::from_settings(db, settings);
    let entry = owner.program_file(db, file);
    let name = p.names.intern("__main__");
    p.files.push(if let Some(source) = source {
        source
    } else {
        read(db, ENTRY, file)?
    });
    p.modules.insert(
        name,
        Module {
            file: ENTRY,
            init: Program::ENTRY,
            package: false,
            parent: None,
        },
    );
    let mut units = vec![Unit {
        name,
        input: Some(entry),
        origin: None,
    }];
    let mut seen = HashSet::new();
    let mut later = std::collections::BTreeMap::new();
    let mut main_visible = false;
    let mut star_targets = HashSet::new();
    let mut providers = std::collections::BTreeSet::new();
    let mut imports_sys = false;
    let mut imports_builtins = false;
    let mut next = 0;
    while next < units.len() {
        let input = units[next].input;
        let origin = units[next].origin;
        next += 1;
        let Some(input) = input else { continue };
        let targets = ty_python_core::source_imports(db, input, origin);
        if !targets.wildcards.is_empty() {
            // The script's bindings may be replaced even if a stub hides
            // the corresponding runtime exports from semantic indexing.
            main_visible |= next == 1;
            star_targets.extend(targets.wildcards.iter().map(ToString::to_string));
        }
        for target in targets.modules.iter().chain(&targets.possible_children) {
            // Built-in modules precede filesystem imports. Extension and
            // ordinary Python modules can be shadowed by the project.
            if let Some(provider) = Provider::named(target.first_component()) {
                providers.insert(provider);
                continue;
            }
            if matches!(target.first_component(), "sys" | "time" | "builtins") {
                imports_sys |= target.first_component() == "sys";
                imports_builtins |= target.first_component() == "builtins";
                main_visible |= target.as_str() == "sys.modules";
                continue;
            }
            if target.as_str() == "__main__" {
                main_visible = true;
                continue;
            }
            let delayed = match discovery {
                super::Discovery::Demand(active)
                    if targets.deferred.binary_search(target).is_ok()
                        && !active.contains(target.as_str()) =>
                {
                    Some(active)
                }
                _ => None,
            };
            for candidate in target.ancestors().collect::<Vec<_>>().into_iter().rev() {
                if delayed.is_some_and(|active| !active.contains(candidate.as_str())) {
                    later.entry(candidate).or_insert(input);
                    continue;
                }
                if !seen.insert(candidate.clone()) {
                    continue;
                }
                let Some(found) =
                    resolve_real_module_confident(db, input.resolver_environment(db), &candidate)
                else {
                    continue;
                };
                let parent = if let Some((parent, leaf)) = candidate.as_str().rsplit_once('.') {
                    let Some(defined) = p.names.find(parent).and_then(|n| p.modules.get(&n)) else {
                        continue;
                    };
                    if !defined.package {
                        continue;
                    }
                    Some((defined.file, p.names.intern(leaf)))
                } else {
                    None
                };
                let id = File::at(units.len());
                let (source, input) = if let Some(file) = found.file(db) {
                    if !file
                        .path(db)
                        .as_system_path()
                        .is_some_and(|path| path.as_str().ends_with(".py"))
                    {
                        continue;
                    }
                    (read(db, id, file)?, Some(owner.program_file(db, file)))
                } else {
                    (
                        Source {
                            name: format!("<namespace {candidate}>"),
                            text: "".into(),
                        },
                        None,
                    )
                };
                p.files.push(source);
                let name = p.names.intern(candidate.as_str());
                p.modules.insert(
                    name,
                    Module {
                        file: id,
                        init: Program::ENTRY,
                        package: found.kind(db).is_package(),
                        parent,
                    },
                );
                units.push(Unit {
                    name,
                    input,
                    origin: Some(found),
                });
            }
        }
    }
    // Resolve the frontier only after the immediate closure is known.
    // A target may also be required by a different module or as the
    // ancestor of an eagerly imported child. Do not read, index or
    // lower deferred sources. Preserve real conditional submodules so
    // from-list import semantics survive the first solve.
    for (candidate, input) in later {
        if !seen.contains(&candidate)
            && let Some(found) =
                resolve_real_module_confident(db, input.resolver_environment(db), &candidate)
            && found.file(db).is_none_or(|f| {
                f.path(db)
                    .as_system_path()
                    .is_some_and(|path| path.as_str().ends_with(".py"))
            })
        {
            p.deferred.insert(p.names.intern(candidate.as_str()));
        }
    }
    // A module can re-export sys under any name. A read in another file
    // can then expose __main__ without a corresponding import statement.
    if seen.iter().any(|m| m.as_str() == "math")
        && !p
            .names
            .find("math")
            .is_some_and(|m| p.modules.contains_key(&m))
    {
        p.catalog.math(&mut p.names);
    }
    if imports_builtins {
        p.catalog.builtins(&mut p.names);
    }
    if imports_sys {
        let (major, minor) = settings.python_version.version.as_tuple();
        p.catalog.system(
            &mut p.names,
            &settings.python_platform.to_string(),
            [major.into(), minor.into(), 5],
        );
    }
    if !main_visible && imports_sys {
        main_visible = units
            .iter()
            .filter_map(|unit| unit.input)
            .any(|input| reads_modules_attribute(db, input));
    }
    for unit in units {
        let init = Func::at(p.functions.len());
        let module = p.modules.get_mut(&unit.name).unwrap();
        module.init = init;
        let id = module.file;
        if star_targets.contains(p.name(unit.name)) {
            let explicit = unit
                .input
                .and_then(|input| {
                    ty_python_core::static_dunder_all::literal_export_sequence(db, input)
                })
                .map(|names| names.iter().map(|n| p.names.intern(n.as_str())).collect());
            p.star_sources.insert(id, explicit);
        }
        let Some(input) = unit.input else {
            initializer(p, id, unit.name, Builder::new())?;
            continue;
        };
        let parsed = ruff_db::parsed::parsed_module(db, input.python_file(db)).load(db);
        if let Some(error) = parsed.errors().first() {
            return Err(Problem::new(
                id,
                range(error.location),
                error.error.to_string(),
            ));
        }
        if let Some(error) = parsed.unsupported_syntax_errors().first() {
            return Err(Problem::new(id, range(error.range), error.to_string()));
        }
        let index = ty_python_core::semantic_index(db, input);
        if let Some(error) = index.semantic_syntax_errors().first() {
            return Err(Problem::new(id, range(error.range), error.to_string()));
        }
        let shared = (id == ENTRY && !main_visible)
            .then(|| ty_python_core::nested_module_references(db, input));
        lower::translate(p, unit.name, &parsed, index, shared, db, unit.origin)?;
    }
    // compile(..., PyCF_ONLY_AST) produces native classes even without
    // an explicit import. Declaring them does not execute the module.
    if p.names.find("compile").is_some() {
        providers.insert(Provider::Ast);
    }
    // Last, so native providers can inspect the names from every
    // implementation file when selecting their reflection metadata.
    for provider in providers {
        let file = File::at(p.files.len());
        let name = p.names.intern(provider.name());
        p.files.push(Source {
            name: format!("<built-in {}>", provider.name()),
            text: "".into(),
        });
        p.modules.insert(
            name,
            Module {
                file,
                init: Func::at(p.functions.len()),
                package: false,
                parent: None,
            },
        );

        let mut body = Builder::new();
        if star_targets.contains(provider.name()) {
            p.star_sources.insert(file, None);
        }
        provider.declare(p, file, &mut body);
        initializer(p, file, name, body)?;
    }
    Ok(())
}

fn initializer(
    p: &mut Program,
    file: File,
    name: Symbol,
    mut body: Builder,
) -> Result<(), Problem> {
    let value = body.emit(BlockId::new(0), Op::None, &[], Span::default());
    body.end(BlockId::new(0), Term::Return(value), Span::default());
    p.functions.push(Function {
        file,
        name,
        params: vec![],
        defaults: vec![],
        captures: vec![],
        body: body
            .finish()
            .map_err(|s| Problem::new(file, Span::default(), s))?
            .into(),
    });
    Ok(())
}

fn read(db: &Database, id: File, file: Input) -> Result<Source, Problem> {
    let name = file.path(db).as_str().to_owned();
    let source = ruff_db::source::source_text(db, file);
    if let Some(error) = source.read_error() {
        return Err(Problem::new(
            id,
            Span::default(),
            format!("{name}: {error}"),
        ));
    }
    if source.as_str().len() > u32::MAX as usize {
        return Err(Problem::new(
            id,
            Span::default(),
            "source exceeds 32-bit byte offsets",
        ));
    }
    Ok(Source {
        name,
        text: source.as_str().into(),
    })
}

// Keep names and AST IDs out of the result so Salsa can backdate edits that
// don't change this capability. Direct 'from' imports use source_imports.
#[salsa::tracked(returns(copy))]
fn reads_modules_attribute<'db>(db: &'db dyn ty_python_core::Db, file: ProgramFile<'db>) -> bool {
    use ruff_python_ast::{
        Expr, ExprKind,
        visitor::{Visitor, walk_expr},
    };
    struct Reads(bool);
    impl<'a> Visitor<'a> for Reads {
        fn visit_expr(&mut self, expr: Expr<'a>) {
            if self.0 {
                return;
            }
            match expr.classify() {
                ExprKind::Attribute(a) if a.attr().as_str() == "modules" => self.0 = true,
                kind => walk_expr(self, kind),
            }
        }
    }
    let parsed = ruff_db::parsed::parsed_module(db, file.python_file(db)).load(db);
    let mut reads = Reads(false);
    reads.visit_body(parsed.suite());
    reads.0
}
