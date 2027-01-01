mod analysis;
mod blockers;
mod syntax;
pub use blockers::{Blocker, BlockerReport, CheckedModule, all_blockers};
mod borrows;
mod callables;
mod character_locals;
mod classes;
mod contracts;
#[cfg(feature = "cranelift")]
mod cranelift;
mod digit_sums;
mod effects;
use imre_regex as fixed_regex;
mod case_membership;
mod extension_calls;
mod frontend;
use frontend::phase::Kind as LoweringKind;

mod guarded_text;
mod integer_updates;
mod ir;
mod ir_dump;
mod json_predicates;
mod json_rows;
mod list_bounds;
mod list_specialization;
mod llvm;
mod loop_fusion;
mod modules;
mod narrowing;
mod numbered_keys;
mod pair_tables;
mod policy;
mod range_specialization;
pub use policy::{IntegerSemantics, OptimizationPolicy};
mod ranges;
mod record_copies;
mod reductions;
#[cfg(test)]
mod single_emission_tests;
#[cfg(test)]
mod slice_sum_validation;
mod sorted_rows;
mod split_fields;
mod tir;
mod truth_results;
mod tuples;
#[cfg(feature = "cranelift")]
pub use tir::explain_cranelift;
pub use tir::explain_file;
#[cfg(feature = "managed-dotnet")]
mod escape;
#[cfg(feature = "managed-dotnet")]
pub mod managed_graph;
mod types;
mod verify;
mod version;
mod watch;
mod write_parts;

use std::borrow::Cow;
/// `IMRE_STAGES=DIR` records per-stage
/// timestamps (ms since process start) in DIR/times.tsv and writes stage dumps.
pub static STAGE_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
pub fn stage_mark(name: &str) {
    let Some(dir) = std::env::var_os("IMRE_STAGES") else {
        return;
    };
    let start = *STAGE_START.get_or_init(std::time::Instant::now);
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::path::Path::new(&dir).join("times.tsv"))
    {
        let _ = writeln!(f, "{name}\t{ms:.3}");
    }
}
pub fn stage_dump(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("IMRE_STAGES") {
        let _ = std::fs::write(std::path::Path::new(&dir).join(name), text);
    }
}
fn stage_dump_ast(path: &Path) {
    if std::env::var_os("IMRE_STAGES").is_none() {
        return;
    }
    let Ok(src) = std::fs::read_to_string(path) else {
        return;
    };
    let t = std::time::Instant::now();
    let parsed = ruff_python_parser::parse_module(&src);
    let us = t.elapsed().as_secs_f64() * 1e6;
    if let Ok(parsed) = parsed {
        stage_dump("ast.txt", &format!("{:#?}", parsed.syntax()));
    }
    stage_dump("parse_us.txt", &format!("{us:.1}"));
}

use std::path::{Path, PathBuf};

/// Python language version used by type checking and native wheel consumers.
pub const PYTHON_VERSION: ruff_python_ast::PythonVersion = version::LANGUAGE;

/// Python implementation identifier used in interpreter metadata and wheel tags.
pub const IMPLEMENTATION_NAME: &str = "imre";

/// File extension of installed native archives linked into an application.
pub const NATIVE_ARCHIVE_EXTENSION: &str = imre_ast::NATIVE_ARCHIVE_EXTENSIONS[1];

/// Startup choices made before a native Python command executes.
#[cfg_attr(test, derive(Default))]
#[derive(Clone, serde::Serialize)]
pub struct CommandFlags {
    pub isolated: bool,
    pub ignore_environment: bool,
    pub context_aware_warnings: bool,
    /// Enable the optional frozen modules at startup.
    pub frozen_modules: bool,
    /// Python's language optimization level; independent of LLVM optimization.
    pub optimize: i32,
    pub safe_path: bool,
    pub no_user_site: bool,
    pub no_site: bool,
    pub dont_write_bytecode: bool,
    pub unbuffered: bool,
    /// A missing override lets the runtime select the mode from the startup locale.
    pub utf8_mode: Option<bool>,
    pub warn_default_encoding: bool,
    /// Command-line or environment warning options make file finalization observable.
    pub has_warning_options: bool,
    /// Warning options supplied on the command line.
    pub warnoptions: Vec<String>,
}

/// The in-memory entry and launcher used by a Python-style `-c` invocation.
pub struct PythonCommand {
    pub source: String,
    pub flags: CommandFlags,
    pub executable: String,
}

#[derive(Default)]
pub struct CompileOptions {
    /// Operating system for the linked runtime. Library callers default to the compiler's target.
    pub target_os: Option<&'static str>,
    /// Compile the supplied command without creating a script in the caller's working directory.
    pub command: Option<PythonCommand>,
    /// Flags and executable for a file launched through the Python command line.
    pub script_startup: Option<(CommandFlags, String)>,
    /// A file describing the branches to include in a closed executable.
    pub entry_profile: Option<PathBuf>,
    /// Limit native lowering to definitions a closed entry program can use.
    pub reachable_only: bool,
    /// Disable optional Imre specializations for native differential testing.
    pub plain_native: bool,
    /// Explicit opt-ins to changes to Python semantics.
    pub policy: OptimizationPolicy,
    /// Marks generated functions for LLVM's AddressSanitizer pass.
    pub address_sanitizer: bool,
    /// Installation paths for the launcher, including sites that do not exist yet.
    pub python_layout: Option<std::sync::Arc<imre_ast::layout::InterpreterLayout>>,
    /// Installed Python sources searched after the bundled library and explicit roots.
    /// File builds can supply this even when there is no interpreter layout.
    pub stdlib_dir: Option<PathBuf>,
    /// Existing user and prefix package directories in the launcher's search order.
    pub site_dirs: Vec<PathBuf>,
    /// Explicit installation roots containing rebuilt native modules and their type stubs.
    pub extension_paths: Vec<PathBuf>,
}

impl CompileOptions {
    /// Return the launcher's flags and path for a Python command or a script.
    pub fn python_startup(&self) -> Option<(&CommandFlags, &str)> {
        self.command
            .as_ref()
            .map(|command| (&command.flags, command.executable.as_str()))
            .or_else(|| {
                self.script_startup
                    .as_ref()
                    .map(|(flags, executable)| (flags, executable.as_str()))
            })
    }

    fn installed_dirs(&self) -> impl Iterator<Item = &PathBuf> {
        let sites = if self
            .python_startup()
            .is_some_and(|(flags, _)| flags.no_site)
        {
            &[][..]
        } else {
            self.site_dirs.as_slice()
        };
        self.stdlib_dir.iter().chain(sites)
    }

    fn load_graph(
        &self,
        path: &Path,
        module_root: Option<&Path>,
        filesystem: watch::FileSystem<'_>,
        site_probes: &mut modules::SiteProbes,
    ) -> Result<modules::SourceGraph, String> {
        if let Some(command) = &self.command {
            return modules::SourceGraph::command(command, self, filesystem, site_probes);
        }
        if let Some((flags, executable)) = &self.script_startup {
            return modules::SourceGraph::script(
                path,
                flags,
                executable,
                self,
                filesystem,
                site_probes,
            );
        }
        modules::SourceGraph::load_with(path, module_root, self, filesystem, site_probes)
    }
}

/// The isolated source origin has a diagnostic filename but no filesystem search root.
#[derive(Clone, Copy)]
enum ProgramEntry<'a> {
    Source(&'a str),
    File(&'a Path, Option<&'a Path>),
}

/// Checks source syntax, ty diagnostics, and Imre's exact type contract.
pub fn check(source: &str) -> Result<(), String> {
    check_with(
        ProgramEntry::Source(source),
        &CompileOptions::default(),
        None,
        Default::default(),
    )
}

/// Compiles a checked module to LLVM IR; the resulting executable uses no CPython.
pub fn compile(source: &str, options: &CompileOptions) -> Result<String, String> {
    if options.entry_profile.is_some() {
        return Err("an entry profile requires a source file and its module name".to_owned());
    }
    let options = CompileOptions {
        target_os: options.target_os,
        reachable_only: options.reachable_only,
        plain_native: options.plain_native,
        policy: options.policy,
        address_sanitizer: options.address_sanitizer,
        ..Default::default()
    };
    compile_with_layout(
        ProgramEntry::Source(source),
        &options,
        CodegenLayout::Whole,
        None,
    )
    .map(|(product, _)| product.into_whole().llvm_ir)
}

/// The generated IR and every source file that must be protected from output writes.
pub struct Compilation {
    pub llvm_ir: String,
    pub input_paths: Vec<PathBuf>,
    pub source_inputs: SourceInputs,
    /// Native archives reached by the static import graph, in link order.
    pub extension_archives: Vec<PathBuf>,
}

/// Files and failed import lookups observed by the source loader.
#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct SourceInputs {
    /// Relink when a wheel or its native dependencies cannot be validated for an executable hit.
    #[serde(skip)]
    pub relink_site_wheel: bool,
    pub files: Vec<(PathBuf, PathBuf, String)>,
    /// Physical sources supplying type declarations without a runtime import.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declaration_files: Vec<(PathBuf, PathBuf, String)>,
    pub missing: Vec<PathBuf>,
    /// File-kind queries that affect import admission without reading a provider's contents.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub file_checks: std::collections::BTreeMap<PathBuf, bool>,
    /// Resolutions of alternate paths used by runpy and guarded declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_file_resolutions: Vec<(PathBuf, Option<PathBuf>)>,
    /// Import search directories and the canonical directories they resolve to.
    #[serde(default)]
    pub directories: Vec<(PathBuf, PathBuf)>,
}

impl SourceInputs {
    /// Every physical source read by this compilation, including type-only imports.
    pub fn source_files(&self) -> impl Iterator<Item = &(PathBuf, PathBuf, String)> {
        self.files.iter().chain(&self.declaration_files)
    }

    /// Paths that a build must protect from being overwritten by its output.
    fn protected_paths(&self, profile: Option<&Path>) -> Vec<PathBuf> {
        self.source_files()
            .map(|(path, _, _)| path.clone())
            .chain(profile.map(Path::to_path_buf))
            .collect()
    }

    pub fn fresh(&self) -> bool {
        self.missing
            .iter()
            .all(|p| matches!(p.try_exists(), Ok(false)))
            && self
                .file_checks
                .iter()
                .all(|(path, expected)| path.is_file() == *expected)
            && self
                .declared_file_resolutions
                .iter()
                .all(|(path, identity)| path.canonicalize().ok().as_ref() == identity.as_ref())
            && self.directories.iter().all(|(p, identity)| {
                p.is_dir() && p.canonicalize().is_ok_and(|now| &now == identity)
            })
            && self.source_files().all(|(p, identity, digest)| {
                !digest.is_empty()
                    && p.canonicalize().is_ok_and(|now| &now == identity)
                    && std::fs::read(p)
                        .is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == digest)
            })
    }
}

/// Checks a closed first-party module graph, inferring its package root when omitted.
pub fn check_file(path: &Path, module_root: Option<&Path>) -> Result<(), String> {
    check_file_with_options(path, module_root, &CompileOptions::default())
}

/// Checks a first-party entry using the same reachability policy as its native build.
pub fn check_file_with_options(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
) -> Result<(), String> {
    check_file_with(path, module_root, options, None, Default::default())
}

/// Checks first-party code against the declarations in explicitly installed extension wheels.
pub fn check_file_with_extensions(
    path: &Path,
    module_root: Option<&Path>,
    extension_paths: &[PathBuf],
) -> Result<(), String> {
    check_file_with_options(
        path,
        module_root,
        &CompileOptions {
            extension_paths: extension_paths.to_vec(),
            ..CompileOptions::default()
        },
    )
}

fn check_file_with(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
    cache: Option<&mut IncrementalCompiler>,
    filesystem: watch::FileSystem<'_>,
) -> Result<(), String> {
    check_with(
        ProgramEntry::File(path, module_root),
        options,
        cache,
        filesystem,
    )
}

fn check_with(
    entry: ProgramEntry<'_>,
    options: &CompileOptions,
    cache: Option<&mut IncrementalCompiler>,
    filesystem: watch::FileSystem<'_>,
) -> Result<(), String> {
    process_program(None, entry, options, filesystem, cache).map(drop)
}

/// Selects the LLVM outputs after the program has been checked.
pub enum CodegenLayout {
    /// Emit a single LLVM module.
    Whole,
    /// Partition functions and initializers by their source module.
    Split,
    /// Emit the complete program for link-time optimization.
    ThinLto,
    /// Return the native units and save a whole-program dump when their LLVM differs.
    SplitWithWhole,
}

/// The ordered code and optional whole-program dump requested by a build.
struct ProgramOutput {
    #[cfg(feature = "cranelift")]
    cranelift: Option<cranelift::Target>,
    layout: CodegenLayout,
    compilation: UnitCompilation,
    whole: Option<String>,
}

/// Check the same closed graph and callable layouts for every entry point.
fn process_program(
    output: Option<&mut ProgramOutput>,
    entry: ProgramEntry<'_>,
    options: &CompileOptions,
    filesystem: watch::FileSystem<'_>,
    cache: Option<&mut IncrementalCompiler>,
) -> Result<SourceInputs, String> {
    let mut site_probes = modules::SiteProbes::default();
    let mut graph = match entry {
        ProgramEntry::Source(source) => modules::SourceGraph::single_for_target(
            source,
            options.reachable_only,
            options.target_os,
        )?,
        ProgramEntry::File(path, root) => {
            stage_dump_ast(path);
            options.load_graph(path, root, filesystem, &mut site_probes)?
        }
    };
    site_probes.record(&mut graph.inputs);
    graph.plain_native = options.plain_native;
    graph.policy = options.policy;
    // Incremental lowering caches can contain already-specialized bodies.
    let cache =
        cache.filter(|_| !options.plain_native && options.policy == OptimizationPolicy::default());
    let mut fixed = checked_lower_with(&mut graph, cache)?;
    let (module, owners) = &mut fixed.ir;
    options.policy.normalize(module);
    let program = callables::layouts(module, std::mem::take(&mut fixed.callables))?;
    verify::module(module).map_err(|error| format!("invalid native IR after lowering: {error}"))?;
    let Some(output) = output else {
        return Ok(graph.inputs);
    };
    if !options.plain_native {
        for original in specialize(module, &program.targets)? {
            if let Some(sites) = &mut fixed.profile_sites
                && let Some(site) = sites.get(&original).cloned()
            {
                sites.insert(owners.len(), site);
            }
            owners.push(owners[original]);
        }
    }
    #[cfg(feature = "cranelift")]
    if let Some(target) = &mut output.cranelift {
        target.emit(module)?;
        return Ok(output
            .compilation
            .native_inputs(graph, options.entry_profile.as_deref()));
    }
    if !options.plain_native && policy::fields::applicable(module) {
        Passes::new(module).run("signed integer fields", policy::fields::specialize)?;
    }
    if std::env::var_os("IMRE_IR_DUMP").is_some_and(|v| !v.is_empty() && v != "0") {
        ir_dump::module(module, "native before LLVM");
    }
    stage_mark("emit-llvm:start");
    output.emit_fixed(&graph, &mut fixed, options, program);
    stage_mark("emit-llvm:done");

    Ok(match entry {
        ProgramEntry::Source(_) => SourceInputs::default(),
        ProgramEntry::File(..) => output
            .compilation
            .native_inputs(graph, options.entry_profile.as_deref()),
    })
}

/// Returns the native units and, when requested, a separate whole-program LLVM dump.
pub fn compile_file_with_layout(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
    layout: CodegenLayout,
) -> Result<(UnitCompilation, Option<String>), String> {
    compile_with_layout(ProgramEntry::File(path, module_root), options, layout, None)
}

/// Compiles one entry module and its statically resolved first-party dependencies.
pub fn compile_file(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
) -> Result<Compilation, String> {
    compile_file_with_layout(path, module_root, options, CodegenLayout::Whole)
        .map(|(compilation, _)| compilation.into_whole())
}

/// Emits a whole native program for ThinLTO.
pub fn compile_file_for_thin_lto(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
) -> Result<UnitCompilation, String> {
    compile_file_with_layout(path, module_root, options, CodegenLayout::ThinLto)
        .map(|(compilation, _)| compilation)
}

/// Compile a checked file directly to a host object and its pre-optimization CLIF.
#[cfg(feature = "cranelift")]
pub fn compile_cranelift(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
    optimize: bool,
) -> Result<(UnitCompilation, Vec<u8>, String), String> {
    let mut output = ProgramOutput::new(CodegenLayout::Whole);
    output.cranelift = Some(cranelift::Target::new(optimize));
    output.compilation.source_inputs = process_program(
        Some(&mut output),
        ProgramEntry::File(path, module_root),
        options,
        Default::default(),
        None,
    )?;
    let (object, text) = output
        .cranelift
        .and_then(|target| target.result)
        .ok_or("Cranelift requires a fixed native program")?;
    Ok((output.compilation, object, text))
}

/// Resolves and checks the source graph once for the requested outputs.
fn compile_with_layout(
    entry: ProgramEntry<'_>,
    options: &CompileOptions,
    layout: CodegenLayout,
    cache: Option<&mut IncrementalCompiler>,
) -> Result<(UnitCompilation, Option<String>), String> {
    let mut output = ProgramOutput::new(layout);
    output.compilation.source_inputs =
        process_program(Some(&mut output), entry, options, Default::default(), cache)?;
    Ok((output.compilation, output.whole))
}

pub struct CodegenUnit {
    pub name: String,
    pub llvm_ir: String,
}

impl ProgramOutput {
    fn new(layout: CodegenLayout) -> Self {
        Self {
            #[cfg(feature = "cranelift")]
            cranelift: None,
            layout,
            compilation: UnitCompilation::default(),
            whole: None,
        }
    }
}

impl CodegenUnit {
    fn new(name: &str, llvm_ir: String) -> Self {
        Self {
            name: name.to_owned(),
            llvm_ir,
        }
    }
}

#[derive(Default)]
pub struct UnitCompilation {
    pub units: Vec<CodegenUnit>,
    pub input_paths: Vec<PathBuf>,
    pub source_inputs: SourceInputs,
    /// Native archives reached by the static import graph, in link order.
    pub extension_archives: Vec<PathBuf>,
}

impl UnitCompilation {
    fn native_inputs(
        &mut self,
        mut graph: modules::SourceGraph,
        profile: Option<&Path>,
    ) -> SourceInputs {
        let (inputs, paths) = graph.disk_inputs(profile);
        self.input_paths = paths;
        self.extension_archives = graph
            .modules
            .into_iter()
            .filter_map(|module| Some(module.archive?.identity))
            .collect();
        inputs
    }

    fn into_whole(mut self) -> Compilation {
        Compilation {
            llvm_ir: self
                .units
                .pop()
                .expect("whole program has one unit")
                .llvm_ir,
            input_paths: self.input_paths,
            source_inputs: self.source_inputs,
            extension_archives: self.extension_archives,
        }
    }
}

/// Reuses ty's semantic queries across revisions of a first-party program in this process.
/// A change confined to literal `int` or `bool` defaults on explicitly typed top-level functions
/// can also reuse completed caller bodies that did not consume those defaults. Each call resolves
/// imports, checks the whole program and runs the requested code generation against current files.
#[derive(Default)]
pub struct IncrementalCompiler {
    cache: analysis::AnalysisCache,
    callers: frontend::CallerCache,
}

impl IncrementalCompiler {
    /// Checks the current revision, including unused definitions in every reachable file.
    pub fn check_file(&mut self, path: &Path, module_root: Option<&Path>) -> Result<(), String> {
        check_file_with(
            path,
            module_root,
            &CompileOptions::default(),
            Some(self),
            Default::default(),
        )
    }

    /// Reports an initial check and subsequent source changes until interrupted. Source
    /// diagnostics are delivered to `report`, so fixing a failed check can produce the next result.
    pub fn watch_file(
        &mut self,
        path: &Path,
        module_root: Option<&Path>,
        report: impl FnMut(Result<(), String>),
    ) -> Result<(), String> {
        self.watch_file_with_options(path, module_root, &CompileOptions::default(), report)
    }

    /// Watches the file graph used by a check with the given entry profile and import roots.
    pub fn watch_file_with_options(
        &mut self,
        path: &Path,
        module_root: Option<&Path>,
        options: &CompileOptions,
        report: impl FnMut(Result<(), String>),
    ) -> Result<(), String> {
        watch::check(self, path, module_root, options, report)
    }

    /// Watches the current revision and declarations in installed extension wheels.
    pub fn watch_file_with_extensions(
        &mut self,
        path: &Path,
        module_root: Option<&Path>,
        extension_paths: &[PathBuf],
        report: impl FnMut(Result<(), String>),
    ) -> Result<(), String> {
        self.watch_file_with_options(
            path,
            module_root,
            &CompileOptions {
                extension_paths: extension_paths.to_vec(),
                ..CompileOptions::default()
            },
            report,
        )
    }

    /// Checks the current revision and emits the same codegen units as [`compile_file_units`].
    pub fn compile_file_units(
        &mut self,
        path: &Path,
        module_root: Option<&Path>,
        options: &CompileOptions,
    ) -> Result<UnitCompilation, String> {
        compile_with_layout(
            ProgramEntry::File(path, module_root),
            options,
            CodegenLayout::Split,
            Some(self),
        )
        .map(|(compilation, _)| compilation)
    }
}

/// Keeps whole-program checking and specialization, then partitions native code by source owner.
pub fn compile_file_units(
    path: &Path,
    module_root: Option<&Path>,
    options: &CompileOptions,
) -> Result<UnitCompilation, String> {
    compile_file_with_layout(path, module_root, options, CodegenLayout::Split)
        .map(|(compilation, _)| compilation)
}

type CheckedIr = (ir::Module, Vec<modules::ModuleId>);
type ProfileSites = std::collections::BTreeMap<usize, std::rc::Rc<types::FunctionSite>>;

pub(crate) struct FixedProgram {
    ir: CheckedIr,
    profile_sites: Option<ProfileSites>,
    #[cfg(feature = "managed-dotnet")]
    declaration_ranges: Vec<ruff_text_size::TextRange>,
    callables: callables::TargetCollector,
}

#[cfg(test)]
fn checked_lower(graph: &mut modules::SourceGraph) -> Result<FixedProgram, String> {
    checked_lower_with(graph, None)
}

fn checked_lower_with(
    graph: &mut modules::SourceGraph,
    cache: Option<&mut IncrementalCompiler>,
) -> Result<FixedProgram, String> {
    checked_lower_observing(graph, cache, |_, _| {})
}

fn checked_lower_observing(
    graph: &mut modules::SourceGraph,
    cache: Option<&mut IncrementalCompiler>,
    report: impl FnOnce(&modules::SourceGraph, &frontend::phase::Report),
) -> Result<FixedProgram, String> {
    let mut cache = cache;
    let lowered = if let Some(compiler) = cache.as_deref_mut() {
        compiler.cache.restore_hints(graph)?;
        let callers = compiler.callers.prepare(graph);
        let result = frontend::lower_with_caller_cache(graph, callers);
        compiler.cache.retain_hints(graph, result.is_ok());
        result
    } else {
        frontend::lower_with_caller_cache(graph, None)
    };
    if let Err(reason) = &lowered {
        report(graph, reason);
    }
    let mut reason = match lowered {
        Ok(fixed) => {
            let contract = analysis::SourceContract::prepare(
                graph,
                cache.map(|compiler| &mut compiler.cache),
                true,
            )?;
            contract.fixed_errors(graph)?;
            contract.check_source(graph, None)?;
            return Ok(fixed);
        }
        Err(reason) => reason,
    };
    if let Some(compiler) = &mut cache {
        compiler.callers = frontend::CallerCache::default();
    }
    // Prefer a specific source-contract error when it explains the missing layout.
    if reason.kind.is_representation()
        || matches!(reason.kind, LoweringKind::GuardedSignature { .. })
    {
        let contract = analysis::SourceContract::prepare(
            graph,
            cache.map(|compiler| &mut compiler.cache),
            false,
        )?;
        if let LoweringKind::GuardedSignature {
            owner,
            missing_layout,
        } = reason.kind
        {
            use ruff_text_size::Ranged;
            let operand = graph.modules[owner.module]
                .parsed
                .suite()
                .at(owner.statement)
                .range();
            if let Some(error) = contract
                .owner(graph)
                .guarded_signature_error(owner.module, operand)
            {
                return Err(error);
            }
            if !missing_layout {
                return Err(reason.to_string());
            }
            reason = reason.classified(LoweringKind::UnsupportedRepresentation);
        }
        contract.check_source(graph, Some(&reason))?;
    }
    Err(reason.to_string())
}

fn specialize(module: &mut ir::Module, targets: &callables::Targets) -> Result<Vec<usize>, String> {
    let mut passes = Passes::new(module);
    if passes.module.policy.wraps_integers() {
        passes.run("proven exact word operations", ranges::simplify_wraps)?;
    }
    passes.run("direct extension calls", extension_calls::specialize)?;
    passes.run("stable list slice iteration", |m| {
        borrows::slices::specialize(m, targets)
    })?;
    passes.run("private JSON record storage", |m| {
        json_rows::specialize(m);
        json_predicates::specialize(m);
    })?;
    passes.run("producer-consumer loop fusion", loop_fusion::specialize)?;
    passes.run("sorted record rows", sorted_rows::specialize)?;
    let mut reader_origins = passes.run("record copy scalarization", record_copies::scalarize)?;
    reader_origins.extend(passes.run("tuple argument scalarization", tuples::scalarize_arguments)?);
    reader_origins.extend(passes.run("scalar predicate returns", truth_results::specialize)?);
    passes.run("tuple scalarization", tuples::scalarize)?;
    passes.run("private integer forwarding", integer_updates::specialize)?;
    passes.run("invariant numeric loop prefixes", |m| {
        reductions::repeated::specialize(m, targets)
    })?;
    passes.run(
        "character local specialization",
        character_locals::specialize,
    )?;
    passes.run("digit reduction fusion", digit_sums::specialize)?;
    passes.run("text write forwarding", write_parts::specialize)?;
    passes.run("integer split fields", split_fields::specialize)?;
    passes.run("guarded integer insertions", numbered_keys::specialize)?;
    passes.run(
        "case-converted string set membership",
        case_membership::specialize,
    )?;
    passes.run("list bounds specialization", list_bounds::specialize)?;
    passes.run("list specialization", list_specialization::specialize)?;
    passes.run(
        "terminal count comparisons",
        reductions::existence::specialize,
    )?;
    passes.run("range specialization", range_specialization::specialize)?;
    passes.run("reduction specialization", reductions::specialize)?;
    passes.run("guarded text specialization", guarded_text::specialize)?;
    passes.run("packed integer-pair tables", pair_tables::specialize)?;
    Ok(reader_origins)
}

/// The pass name identifies both its IR checkpoint and its timing row.
/// Keep the verifier and checkpoint dumper out of the transform duration.
struct Passes<'a> {
    module: &'a mut ir::Module,
    profile: Option<std::io::BufWriter<std::fs::File>>,
}

impl<'a> Passes<'a> {
    fn new(module: &'a mut ir::Module) -> Self {
        let profile = std::env::var_os("IMRE_STAGES").and_then(|directory| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(Path::new(&directory).join("passes.tsv"))
                .ok()
                .map(std::io::BufWriter::new)
        });
        Self { module, profile }
    }

    fn run<T>(
        &mut self,
        stage: &'static str,
        transform: impl FnOnce(&mut ir::Module) -> T,
    ) -> Result<T, String> {
        use std::io::Write;
        let start = self.profile.as_ref().map(|_| std::time::Instant::now());
        let value = transform(self.module);
        let elapsed = start.map(|time| time.elapsed());
        let checked = verify_after(self.module, stage);
        if let (Some(output), Some(start), Some(elapsed)) = (&mut self.profile, start, elapsed) {
            let checkpoint = start.elapsed().saturating_sub(elapsed);
            let _ = writeln!(
                output,
                "{stage}\t{}\t{}",
                elapsed.as_nanos(),
                checkpoint.as_nanos()
            );
        }
        checked.map(|()| value)
    }
}

/// Names the first stage that produces malformed IR, before later passes consume it.
fn verify_after(module: &ir::Module, stage: &str) -> Result<(), String> {
    tir::checkpoint(module, stage);
    #[cfg(any(debug_assertions, test, feature = "verify-ir"))]
    {
        verify::module(module)
            .map_err(|error| format!("internal compiler error: invalid IR after {stage}: {error}"))
    }
    #[cfg(not(any(debug_assertions, test, feature = "verify-ir")))]
    {
        let _ = (module, stage);
        Ok(())
    }
}

/// Python applies file encodings and source-file indentation policy only to disk input.
#[derive(Clone, Copy, PartialEq)]
enum SourceKind {
    DiskFile,
    File,
    Command,
}

/// Normalize physical newlines before Ruff, ty, and source-range checks.
fn normalize_source(source: &str, kind: SourceKind) -> Result<Cow<'_, str>, String> {
    if source.contains('\0') {
        return Err("source code cannot contain null bytes".into());
    }
    // Python normalizes physical newlines even inside raw and triple-quoted strings.
    // Escaped `\r` characters remain untouched because they contain no physical CR.
    let source = if source.contains('\r') {
        Cow::Owned(source.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(source)
    };
    // String-backed file inputs retain their UTF-8 contract. Disk files are already decoded.
    if kind == SourceKind::File
        && let Some(encoding) = imre_ast::source_encoding::declared_encoding(&source)
        && !matches!(
            encoding.to_ascii_lowercase().as_str(),
            "utf-8" | "utf_8" | "utf8"
        )
    {
        return Err(format!(
            "unsupported source encoding {encoding:?}; use utf-8"
        ));
    }
    Ok(source)
}

struct DiskSource {
    text: String,
}

impl DiskSource {
    /// Keep the read buffer when the decoder borrowed all of it.
    fn decode(path: &Path, bytes: Vec<u8>) -> Result<Self, String> {
        use imre_ast::source_encoding::{SourceDecodeError, decode_disk_source};
        let (text, _) = decode_disk_source(bytes, path).map_err(|error| {
            let path = path.display();
            match error {
                SourceDecodeError::Invalid(msg, Some(range)) => {
                    format!("  File \"{path}\", line {}\nSyntaxError: {msg}", range.line)
                }
                SourceDecodeError::Invalid(msg, None) | SourceDecodeError::NonText(msg) => {
                    format!("{path}: SyntaxError: {msg}")
                }
                SourceDecodeError::Null => format!("{path}: source code cannot contain null bytes"),
                SourceDecodeError::Unsupported(codec) => {
                    format!("{path}: native source decoder for '{codec}' is unavailable")
                }
                SourceDecodeError::Allocation => format!("{path}: out of memory decoding source"),
            }
        })?;
        Ok(Self { text })
    }
}

#[cfg(test)]
mod tests {
    use super::{CompileOptions, compile};

    #[test]
    fn syntax_errors_point_at_the_insertion_site() {
        let source = "def f(x: int)\n    return x\n";
        let error = super::check(source).unwrap_err();
        assert!(
            error.ends_with(concat!(
                ":1:14: Imre: SyntaxError: Expected `:`, found newline\n",
                "  |\n",
                "1 | def f(x: int)\n",
                "  |              ^ insert `:` here"
            )),
            "{error}"
        );
        assert_eq!(
            compile(source, &CompileOptions::default()).unwrap_err(),
            error
        );
        let error = super::check("if True  # missing colon\n    pass\n").unwrap_err();
        assert!(error.contains(":1:8: Imre: SyntaxError"), "{error}");
        let error = super::check("print([1, 2]  # )\n").unwrap_err();
        assert!(
            error.contains(":1:6: Imre: SyntaxError: unclosed `(`"),
            "{error}"
        );
        assert!(error.contains("^ missing closing `)`"), "{error}");
    }

    #[test]
    fn diagnostics_use_character_columns_and_display_widths() {
        let error = super::check("def f():\n\treturn '漢' + 42\nprint(f())\n").unwrap_err();
        assert!(
            error.contains(":2:15: Imre: cannot add `str` and `int`"),
            "{error}"
        );
        assert!(
            error.contains("2 |     return '漢' + 42\n  |            ----   ^^"),
            "{error}"
        );
        assert!(error.contains("str()"), "{error}");

        let error = super::check(&format!("print('{}\x1b' + 42)\n", "a".repeat(8192))).unwrap_err();
        assert!(
            error.len() < 1024 && error.contains("42)") && !error.contains('\x1b'),
            "{error}"
        );
    }

    #[test]
    fn argument_diagnostics_follow_the_declaration_across_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.py");
        let helper = dir.path().join("helper.py");
        std::fs::write(&file, "from helper import show\nshow('two')\n").unwrap();
        let mut compiler = super::IncrementalCompiler::default();
        for (prefix, line) in [("", 1), ("# moved\n", 2)] {
            std::fs::write(
                &helper,
                format!("{prefix}def show(n: int) -> None:\n    print(n)\n"),
            )
            .unwrap();
            let error = compiler.check_file(&file, None).unwrap_err();
            assert!(
                error.contains("main.py:2:6: Imre: expected int, got str"),
                "{error}"
            );
            assert!(error.contains("2 | show('two')\n  |      ^^^^^"), "{error}");
            assert!(error.contains(&format!("helper.py:{line}:13")), "{error}");
            assert!(
                error.contains("def show(n: int)") && error.contains("type declared here"),
                "{error}"
            );
            assert_eq!(error, super::check_file(&file, None).unwrap_err());
        }
    }

    #[test]
    fn missing_arguments_show_the_required_parameter() {
        let error =
            super::check("def add(x: int, y: int) -> int:\n    return x + y\nprint(add(1))\n")
                .unwrap_err();
        assert!(error.contains("missing required argument \"y\""), "{error}");
        assert!(error.contains("1 | def add(x: int, y: int)"), "{error}");
        assert!(error.contains("--- parameter `y` declared here"), "{error}");
        assert!(
            error.contains("3 | print(add(1))\n  |       ^^^^^^"),
            "{error}"
        );
    }

    #[test]
    fn errors_explain_conflicts_and_only_suggest_unambiguous_fixes() {
        let error = super::check(
            "def pick(flag: bool):\n    if flag: return 1\n    return 'no'\nprint(pick(True))\n",
        )
        .unwrap_err();
        assert!(
            error.contains("returns `str`") && error.contains("previously returned `int`"),
            "{error}"
        );
        let error = super::check("items = [1, 'a']\n").unwrap_err();
        assert!(
            error.contains("first element is `int`") && error.contains("this element is `str`"),
            "{error}"
        );

        let error = super::check(
            "def length(x: str | None) -> int:\n    return len(x)\nprint(length('a'))\n",
        )
        .unwrap_err();
        assert!(
            error.contains("str | None") && error.contains("x is not None"),
            "{error}"
        );
        let error =
            super::check("def show(answer: int):\n    print(anwser)\nshow(1)\n").unwrap_err();
        assert!(error.contains("did you mean `answer`?"), "{error}");
        let error = super::check("def show(cat: int, cut: int):\n    print(cot)\nshow(1, 2)\n")
            .unwrap_err();
        assert!(!error.contains("did you mean"), "{error}");
    }

    #[test]
    fn plain_native_keeps_scalar_arithmetic_and_checked_subscripts() {
        let source = r#"
def compute(x: int, text: str, words: list[str], n: int) -> int:
    for i in range(n):
        x = (x * x + i) & 65535
    for i in range(len(text)):
        x += ord(text[i])
    counts: dict[str, int] = {}
    for word in words:
        counts[word] = counts.get(word, 0) + 1
    return x + len(counts)
"#;
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..CompileOptions::default()
            };
            let llvm = compile(source, &options).unwrap();
            for specialized in [
                "%masked_state",
                "call i64 @low_word(",
                "call i64 @imre_scalar_prefix(",
                "call i64 @imre_dict_count_strings(",
                "call void @imre_dict_accumulate_default(",
            ] {
                assert_eq!(llvm.contains(specialized), !plain_native, "{specialized}");
            }
            for checked in [
                "call i64 @int_mul(",
                "call ptr @imre_str_get(",
                "call i64 @imre_ord(",
            ] {
                assert_eq!(llvm.contains(checked), plain_native, "{checked}");
            }
        }
    }

    #[test]
    fn private_complex_loop_keeps_checked_fallbacks_in_both_modes() {
        let source = r#"
def advance(a: float, b: float, limit: int) -> float:
    value = 0j
    step = complex(a, b)
    while abs(value) <= 2 and limit > 0:
        value = value**2 + step
        limit -= 1
    return value.imag
"#;
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..CompileOptions::default()
            };
            let llvm = compile(source, &options).unwrap();
            for name in ["abs", "square_real", "square_imag"] {
                assert!(llvm.contains(&format!("call double @imre_complex_{name}(")));
            }
            // The square needs a magnitude guard. The comparison needs
            // a second guard just below the squared limit.
            for bound in ["0x5F30000000000000", "0x400FFFFFFFE00000"] {
                assert_eq!(llvm.contains(bound), !plain_native, "{bound}");
            }
        }
    }

    #[test]
    fn rejects_builtin_subclasses_at_the_base_expression() {
        let error =
            super::check("class Label(str):\n    pass\nprint(Label('text'))\n").unwrap_err();
        assert!(
            error.contains(":1:13:") && error.contains("str subclass"),
            "{error}"
        );
    }

    #[test]
    fn default_expressions_are_checked_at_the_function_definition() {
        let directory = tempfile::tempdir().unwrap();
        let entry = directory.path().join("main.py");
        std::fs::write(
            &entry,
            "def fail(): raise ValueError('header')\ndef get(callback=fail()): return callback\n",
        )
        .unwrap();
        let error = super::check_file(&entry, None).unwrap_err();
        assert!(error.contains("2:18: Imre: defaults must be"), "{error}");
    }

    #[test]
    fn selected_disk_source_uses_physical_bytes_and_decoded_spans() {
        use ruff_text_size::Ranged;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.py");
        let raw = b"#!/usr/bin/python\r# coding: latin-1\rvalue = '\xe9'; other = 1";
        std::fs::write(&path, raw).unwrap();
        let graph = crate::modules::SourceGraph::load(&path, None, &[]).unwrap();
        let module = &graph.modules[graph.entry];
        let second = module.parsed.syntax().body().at(1).range();
        assert_eq!(&module.source[second], "other = 1");
        assert!(module.source.ends_with("value = 'é'; other = 1"));
        assert_eq!(
            graph.inputs.files[graph.entry].2,
            blake3::hash(raw).to_hex().as_str()
        );
        for raw in ["s = 'π'\n", "s = 'π'\r\n", "# coding: utf_8\rs = 'π'"] {
            let bytes = raw.as_bytes().to_vec();
            let allocation = bytes.as_ptr();
            let capacity = bytes.capacity();
            let decoded = super::DiskSource::decode(&path, bytes).unwrap();
            assert_eq!(decoded.text.as_ptr(), allocation);
            assert_eq!(
                (decoded.text.as_str(), decoded.text.capacity(),),
                (raw, capacity)
            );
        }
        let err = super::DiskSource::decode(&path, b"\xef\xbb\xbf# coding: utf8\n#\xff".to_vec())
            .err()
            .unwrap();
        assert_eq!(
            err,
            format!(
                "  File \"{}\", line 1\nSyntaxError: encoding problem: utf8 with BOM",
                path.display()
            )
        );
    }

    #[test]
    fn a_callback_preserves_later_operand_diagnostics() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app.py");
        let source = r#"from typing import Callable
def publish(a: int, b: int, send: Callable[[int], None]) -> None:
    send(a + b)

def report(value: int) -> None:
    print(value)

publish(3, 5, report)
values: list[int] = [3]
values.append(True)
print(values)
"#;
        std::fs::write(&app, source).unwrap();
        let error = super::check_file(&app, None).unwrap_err();
        assert!(
            error.contains("app.py:10:15: Imre: expected int, got bool"),
            "{error}"
        );
        std::fs::write(&app, source.replace("append(True)", "append(4)")).unwrap();
        super::compile_file(&app, None, &CompileOptions::default()).unwrap();
    }

    #[test]
    fn exact_integer_bisect_uses_checked_list_search() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.py");
        std::fs::write(&path, "from bisect import bisect_left, bisect_right\ndef search(a: list[int], x: int) -> int:\n    return bisect_left(a, x) + bisect_right(a, x)\nprint(search([1, 2, 2], 2))\n").unwrap();
        let ir = super::compile_file(&path, None, &CompileOptions::default())
            .unwrap()
            .llvm_ir;
        assert!(ir.contains("call i64 @imre_list_bisect_left("));
        assert!(ir.contains("call i64 @imre_list_bisect_right("));
    }

    #[test]
    fn bounded_integer_bisect_uses_checked_list_search() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.py");
        std::fs::write(&path, "from bisect import bisect_left, bisect_right\ndef search(a: list[int], x: int) -> int:\n    return bisect_left(a, x, 1, 3, key=None) + bisect_right(a, x, hi=None, key=None) + bisect_left(key=None, x=x, a=a)\nprint(search([1, 2, 2], 2))\n").unwrap();
        let ir = super::compile_file(&path, None, &CompileOptions::default())
            .unwrap()
            .llvm_ir;
        assert!(ir.contains("call i64 @imre_list_bisect_left_bounds("));
        assert!(ir.contains("call i64 @imre_list_bisect_right_bounds("));
        assert!(ir.contains("call i64 @imre_list_bisect_left("));
    }

    #[test]
    fn native_integer_tuple_bisect_uses_flat_search() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.py");
        std::fs::write(
            &path,
            include_str!("../../../tests/fixtures/bisect_int_tuple.py"),
        )
        .unwrap();
        let ir = super::compile_file(&path, None, &CompileOptions::default())
            .unwrap()
            .llvm_ir;
        assert!(ir.contains("call i64 @imre_tuple_bisect_left("));
        assert!(ir.contains("call i64 @imre_tuple_bisect_right("));
        assert!(ir.contains("call i64 @imre_tuple_bisect_left_bounds("));
        assert!(ir.contains("call i64 @imre_tuple_bisect_right_bounds("));
    }

    #[test]
    fn inference_outcomes_survive_a_directory_rename() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("ordinary");
        let renamed = root
            .path()
            .join("inference is waiting for a function return type");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(
            original.join("display.py"),
            "def display() -> str:\n    return str(1.25)\n\nprint(display())\n",
        )
        .unwrap();
        std::fs::write(
            original.join("saved.py"),
            "def waiting():\n    return waiting()\n\ndef witness() -> bool:\n    return isinstance(3, waiting())\n\nprint('steady')\n",
        )
        .unwrap();
        std::fs::write(
            original.join("recursive.py"),
            "def waiting():\n    return waiting()\n\nwaiting()\n",
        )
        .unwrap();

        // An operand may wait even though the enclosing expression replaces its result.
        std::fs::write(
            original.join("replace.py"),
            "def waiting():\n    return waiting()\n\ndef witness() -> str:\n    return 'x'.replace(waiting(), 'y')\n\nprint('steady')\n",
        )
        .unwrap();
        std::fs::write(
            original.join("stalled_forwards.py"),
            concat!(
                "def left(x: int):\n    return right(x)\n\n",
                "def right(x: int):\n    return left(x)\n\n",
                "def forward(x: int):\n    return leaf(x)\n\n",
                "def leaf(x: int):\n    return x + 1\n\n",
                "def bad(x: int):\n    return unknown\n\n",
                "print(forward(3))\n",
            ),
        )
        .unwrap();
        let check = |directory: &std::path::Path| {
            let program = super::compile_file(
                &directory.join("display.py"),
                None,
                &CompileOptions::default(),
            )
            .unwrap();
            assert!(program.llvm_ir.contains("@imre_typed_start("));
            let error = super::check_file(&directory.join("replace.py"), None).unwrap_err();
            assert!(
                error.contains("replace.py:5:12:") && error.contains("str.replace"),
                "{error}"
            );
            for (file, diagnostic) in [
                (
                    "stalled_forwards.py",
                    "14:12: Imre: cannot find `unknown` in this scope",
                ),
                (
                    "saved.py",
                    "5:26: Imre: isinstance requires supported static classes",
                ),
                (
                    "recursive.py",
                    "1:1: Imre: cannot infer function return type. Add a return annotation",
                ),
            ] {
                let path = directory.join(file).canonicalize().unwrap();
                let error = super::check_file(&path, None).unwrap_err();
                assert_eq!(
                    error.lines().next().unwrap(),
                    format!("{}:{diagnostic}", path.display())
                );
            }
        };
        check(&original);
        std::fs::rename(&original, &renamed).unwrap();
        check(&renamed);
    }

    #[test]
    fn comments_do_not_change_normalized_intrinsic_imports() {
        let root = tempfile::tempdir().unwrap();
        let entry = root.path().join("main.py");
        let source = "import ｍａｔｈ\nprint(ｍａｔｈ.sqrt(42))\n";
        for comment in ["", "# code\n"] {
            std::fs::write(&entry, format!("{source}{comment}")).unwrap();
            super::check_file(&entry, None).unwrap();
            super::compile_file(&entry, None, &CompileOptions::default()).unwrap();
        }

        std::fs::write(
            root.path().join("scores.py"),
            "def twice(x: int) -> int:\n    return x + x\n\ndef total() -> int:\n    return twice('x')\n",
        )
        .unwrap();
        let source = "import ｍａｔｈ\nimport scores\nif False:\n    print(ｍａｔｈ.sqrt(42))\nprint(scores.total())\n";
        let errors = ["", "# code\n"].map(|comment| {
            std::fs::write(&entry, format!("{source}{comment}")).unwrap();
            super::check_file(&entry, None).unwrap_err()
        });
        assert!(errors[0].contains("scores.py:5:18"), "{}", errors[0]);
        assert_eq!(errors[0], errors[1]);
    }

    #[test]
    fn set_construction_uses_dictionary_keys() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("main.py");
        let keys = "keys = set({'first': 1, 'second': 2})";
        for value in ["[3, 7]", "{'values': [3, 7]}['values']"] {
            let source = format!("{keys}\nprint({value}, len(keys), 'second' in keys)\n");
            std::fs::write(&path, source).unwrap();
            super::compile_file(&path, None, &CompileOptions::default()).unwrap();
        }
    }

    #[test]
    fn module_list_writes_respect_the_element_declaration() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("app.py");
        let body = "def record():\n    events.append('rhs')\n";
        for declaration in ["events = []", "events: list[str] = []"] {
            std::fs::write(
                &path,
                format!("{declaration}\n{body}record()\nprint(events)\n"),
            )
            .unwrap();
            super::check_file(&path, None).unwrap();
        }

        std::fs::write(&path, format!("events: list[int] = []\n{body}")).unwrap();
        let error = super::check_file(&path, None).unwrap_err();
        assert!(
            error.contains("app.py:3:19: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn mixed_appends_respect_declared_module_list_storage() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("app.py");
        for (first, second, line) in [("7", "'rhs'", 7), ("'rhs'", "7", 4)] {
            let source = format!(
                "events = []\n\ndef first():\n    events.append({first})\n\ndef second():\n    events.append({second})\n\nfirst()\nsecond()\n"
            );
            std::fs::write(&path, &source).unwrap();
            let error = super::check_file(&path, None).unwrap_err();
            assert!(error.contains(&format!("app.py:{line}:19:")), "{error}");
            std::fs::write(
                &path,
                source.replace("events = []", "events: list[int] = []"),
            )
            .unwrap();
            let error = super::check_file(&path, None).unwrap_err();
            assert!(
                error.contains(&format!("app.py:{line}:19: Imre: expected int, got str")),
                "{error}"
            );
        }
    }

    #[test]
    fn list_index_checks_its_arguments_in_source_order() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("app.py");
        let check = |first, second| {
            std::fs::write(&path, format!(
                "def integer(n: int) -> int: return n\nanswer = [7, 8].index(\n    integer({first}),\n    integer({second}),\n)\nprint(answer)\n"
            )).unwrap();
            super::check_file(&path, None)
        };
        let error = check("8", "0").unwrap_err();
        assert!(
            error.contains("app.py:2:10:") && error.contains("index"),
            "{error}"
        );
        for (first, line) in [("'needle'", 3), ("8", 4)] {
            let error = check(first, "'start'").unwrap_err();
            assert!(
                error.contains("invalid-argument-type")
                    && error.contains(&format!("app.py:{line}:13")),
                "{error}"
            );
        }
    }

    #[test]
    fn indexed_store_respects_declared_module_list_storage() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("app.py");
        let source = "events = []\n\ndef replace():\n    events[0] = 7\n\ndef add():\n    events.append('rhs')\n\nadd()\nreplace()\n";
        std::fs::write(&path, source).unwrap();
        let error = super::check_file(&path, None).unwrap_err();
        assert!(error.contains("app.py:7:19:"), "{error}");
        std::fs::write(
            &path,
            source.replace("events = []", "events: list[int] = []"),
        )
        .unwrap();
        let error = super::check_file(&path, None).unwrap_err();
        assert!(
            error.contains("app.py:7:19: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn native_bytearray_construction_preserves_argument_and_return_contracts() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("main.py");
        std::fs::write(
            &path,
            "buffer = bytearray()\nbuffer.append(97)\nprint(len(buffer))\n",
        )
        .unwrap();
        super::check_file(&path, None).unwrap();

        std::fs::write(
            &path,
            "def identity(x: int) -> int:\n    return x\n\nbuffer = bytearray()\nprint(identity('x'))\n",
        )
        .unwrap();
        assert!(super::check_file(&path, None).is_err());

        std::fs::write(
            &path,
            "def build() -> int:\n    buffer = bytearray()\n    return 'bad'\n\nprint(build())\n",
        )
        .unwrap();
        let error = super::check_file(&path, None).unwrap_err();
        assert!(error.contains("expected int, got str"), "{error}");
    }

    const INFERRED_SET_GATHER: &str = "def gather(text):\n    values = set()\n    for char in text:\n        values.add(char)\n    return sorted(values)\n";

    #[test]
    fn an_existing_aliased_mutable_return_keeps_its_owner() {
        let source = "def relay(items):\n    alias = items\n    return alias\ndef update(items):\n    other = items\n    other.append('b')\n    return items\nvalues = ['a']\nresult = update(relay(values))\nprint(result is values, values)\n";
        super::check(source).unwrap();
        let invalid = format!("{source}status: int = True\n");
        let error = super::check(&invalid).unwrap_err();
        assert!(error.contains("expected int, got bool"), "{error}");
    }

    #[test]
    fn a_declared_and_a_mutating_consumer_can_share_an_inferred_producer() {
        let prefix = format!(
            "{INFERRED_SET_GATHER}def inspect(items: list[str]) -> int: return len(items)\ndef update(items):\n    items.append('b')\n    return items\n"
        );
        for usage in [
            "print(inspect(gather('a')), update(gather('b')))\n",
            "print(update(gather('b')), inspect(gather('a')))\n",
        ] {
            super::check(&format!("{prefix}{usage}")).unwrap();
        }
    }

    #[test]
    fn mutable_document_arguments_preserve_independent_any_parameters() {
        let source = r#"from dataclasses import dataclass
from numbers import Number
from typing import Any
from tomli import loads
from tomli_w import dumps

@dataclass(kw_only=True, repr=False)
class Settings:
    table: dict[str, Any]

def is_number(value: Any) -> bool:
    return isinstance(value, Number)

def update(table: dict[str, Any]) -> dict[str, Any]:
    table["name"] = "new"
    return table

doc = loads('name = "old"')
settings = Settings(table=doc)
print(dumps(update(settings.table)))
print(dumps(doc))
print(is_number(3))
"#;
        let llvm = super::compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call i32 @imre_system_exit_code_kind("));
        assert!(llvm.contains("call i64 @imre_document_v2_ParseToml("));
    }

    #[test]
    fn unsupported_handle_comparisons_are_diagnosed_before_lowering() {
        for source in [
            "import tomli\nv = tomli.loads('x = 1')\nprint(v == v != v)\n",
            "import logging\nv = logging.getLogger('x')\nprint(v != v)\n",
            "import asyncio\nv = asyncio.Semaphore(1)\nprint(v != v)\n",
            "from tempfile import TemporaryDirectory\nv = TemporaryDirectory()\nprint(v == v)\n",
        ] {
            let error = super::check(source).unwrap_err();
            assert!(
                error.contains("unsupported comparison for these types"),
                "{error}"
            );
        }
    }

    #[test]
    fn unsupported_operations_on_shared_tuple_types_have_bounded_diagnostics() {
        let mut source = String::from("def f(x0: int) -> None:\n");
        for i in 0..14 {
            source.push_str(&format!("    x{} = (x{i}, x{i})\n", i + 1));
        }
        super::check(&source).unwrap();
        for operation in [
            "    x14()\n",
            "    with x14:\n        pass\n",
            "    raise x14\n",
        ] {
            let error = super::check(&format!("{source}{operation}")).unwrap_err();
            assert!(error.len() < 2048, "diagnostic had {} bytes", error.len());
        }
    }

    #[test]
    fn incremental_checks_recover_when_a_custom_iterator_becomes_a_native_method() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.py");
        let source = "class Items:\n    def __iter__(self):\n        return self\n    def __next__(self) -> int:\n        return 3\nprint(next(Items()))\n";
        let mut compiler = super::IncrementalCompiler::default();
        std::fs::write(&path, source).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:2:5:") && error.contains("__iter__ requires an Iterator[T]"),
            "{error}"
        );
        let typed = source.replace("def __iter__(self):", "def __iter__(self) -> 'Items':");
        std::fs::write(&path, typed.replace("return 3", "return '3'")).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:5:16:") && error.contains("expected int"),
            "{error}"
        );
        std::fs::write(&path, typed).unwrap();
        compiler.check_file(&path, None).unwrap();

        let source =
            "class Items:\n    def take(self) -> int:\n        return 3\nprint(Items().take())\n";
        std::fs::write(&path, source).unwrap();
        compiler.check_file(&path, None).unwrap();
        std::fs::write(&path, source.replace("return 3", "return 'bad'")).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:3:16: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn nonconvergent_list_hints_preserve_diagnostics_and_later_checks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("subject.py");
        let mut compiler = super::IncrementalCompiler::default();
        // Repeated insertions can ask for types from the same nonconvergent scope.
        for writes in [
            "rows.append((a, b))",
            "rows.append(a)",
            "rows.append(a)\n        rows.extend([b])",
        ] {
            let expected = "iterator values require an immediate";
            let source = format!(
                "def f():\n    rows = []\n    for a, b in zip([1], [2], strict=True):\n        {writes}\n    nested = []\n    for _ in range(2):\n        nested = zip(nested)\nf()\n"
            );
            std::fs::write(&path, source).unwrap();
            let error = compiler.check_file(&path, None).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        std::fs::write(
            &path,
            "def f():\n    rows = []\n    for c in 'xy':\n        rows.append(c)\n    return rows\nf()\n",
        )
        .unwrap();
        compiler.check_file(&path, None).unwrap();
    }

    #[test]
    fn reject_starred_tuple_displays_before_expanding_their_fields() {
        let mut globals = String::from("a0 = (1,)\n");
        for i in 1..=16 {
            globals.push_str(&format!("a{i} = (*a{}, *a{})\n", i - 1, i - 1));
        }
        let function = format!(
            "def f() -> int:\n    {}return 1\n",
            globals.replace('\n', "\n    ")
        );
        for rejected in [
            globals.as_str(),
            function.as_str(),
            "def f(x: tuple[int] = (*(1,),)) -> int:\n    return 0\n",
        ] {
            let error = super::check(rejected).unwrap_err();
            assert!(
                error.contains("starred elements in tuple displays"),
                "{error}"
            );
        }
        super::check("def f(x: int) -> int:\n    a, *rest = (x, x)\n    b = [*rest]\n    return a + len(b)\n").unwrap();
    }

    #[test]
    fn deep_source_returns_a_diagnostic_but_wide_displays_compile() {
        for expression in [
            format!("{}1", "-".repeat(4096)),
            format!("{}1", "1+".repeat(4096)),
            format!("{}1{}", "[".repeat(2048), "]".repeat(2048)),
            format!("x{}", ".x".repeat(4096)),
        ] {
            let error = super::check(&format!("print({expression})\n")).unwrap_err();
            assert!(error.contains("syntax complexity limit"), "{error}");
        }
        let flat = format!("print(len([{}]))\n", "(1 + 2),".repeat(256));
        compile(&flat, &CompileOptions::default()).unwrap();

        let calls = vec!["part()"; 84].join(" + ");
        super::analysis::check_source_complexity(&format!("table = tuple({calls})\n")).unwrap();
        for expression in [
            format!("f{}", "()".repeat(128)),
            format!("f({}){}", "1+".repeat(50) + "1", "[0]".repeat(50)),
            vec!["f()"; 128].join(" + "),
        ] {
            assert!(super::analysis::check_source_complexity(&expression).is_err());
        }

        let clauses = "row is not None or ".repeat(64);
        super::check(&format!(
            "def f(row: int | None) -> bool:\n    return {clauses}False\n"
        ))
        .unwrap();
        let wide_boolean = "flag or ".repeat(4096);
        assert!(
            super::check(&format!(
                "def f(flag: bool):\n    return {wide_boolean}False\n"
            ))
            .unwrap_err()
            .contains("syntax complexity limit")
        );
        let handlers = format!(
            "handlers = {{{}}}\n",
            "0: lambda first, second: second, ".repeat(128)
        );
        super::analysis::check_source_complexity(&handlers).unwrap();
        let nested_defaults = format!(
            "f = {}0{}\n",
            "lambda a=0, b=".repeat(128),
            ": b".repeat(128)
        );
        assert!(super::analysis::check_source_complexity(&nested_defaults).is_err());

        let conditional = "1 if True or False else ".repeat(256);
        assert!(
            super::check(&format!("print({conditional}0)\n"))
                .unwrap_err()
                .contains("syntax complexity limit")
        );

        let fields = "{1 + 2} ".repeat(256);
        super::check(&format!("print(f'{fields}')\n")).unwrap();
        for fields in [
            format!("{fields}{{{}}}", "1+".repeat(256) + "1"),
            format!("{{{}}}{fields}", "1+".repeat(256) + "1"),
        ] {
            let error = super::check(&format!("print(f'{fields}')\n")).unwrap_err();
            assert!(error.contains("syntax complexity limit"), "{error}");
        }
    }

    #[test]
    fn joins_conditional_writes_in_boolean_conditions() {
        for operator in ["and", "or"] {
            let source = format!(
                "def check(flag: bool) -> bool:\n    if (first := flag) {operator} (last := flag):\n        pass\n    return first\n"
            );
            super::check(&source).unwrap();
            assert!(super::check(&source.replace("return first", "return last")).is_err());
        }
    }

    #[test]
    fn nested_conditional_values_join_assignments_from_every_arm() {
        let source = "def f(flag: bool, value: int | None) -> int:\n    kept = 7\n    selected = (saved := kept) if flag else ((saved := value) if value is not None else (saved := 0))\n    return saved + selected + kept\n";
        super::check(source).unwrap();
        assert!(super::check(&source.replace("(saved := 0)", "0")).is_err());
    }

    #[test]
    fn nested_boolean_exits_preserve_only_guaranteed_writes() {
        let source = "def f(flag: bool, other: bool) -> bool:\n    result = (saved := flag) and (other or (flag and (saved := other)))\n    return saved\n";
        super::check(source).unwrap();
        assert!(super::check(&source.replace("(saved := flag)", "flag")).is_err());
    }

    #[test]
    fn elif_chains_count_toward_branch_depth() {
        let flat = format!("if False: pass\n{}", "elif False: pass\n".repeat(10_000));
        let nested = format!(
            "if False: pass\n{}else:\n    if False: pass\n{}",
            "elif False: pass\n".repeat(60),
            "    elif False: pass\n".repeat(60)
        );
        for source in [flat, nested] {
            let error = super::check(&source).unwrap_err();
            assert!(error.contains("syntax complexity limit"), "{error}");
        }
        super::check(&"if False: pass\nelif False: pass\n".repeat(128)).unwrap();
    }

    #[test]
    fn limits_exception_handlers_per_try_statement() {
        let handler = "except ValueError:\n    pass\n";
        let chain = |count| format!("try:\n    pass\n{}", handler.repeat(count));
        super::check(&chain(96)).unwrap();
        let error = super::check(&chain(97)).unwrap_err();
        assert!(error.contains("exception handler limit"), "{error}");
        super::check(&chain(2).repeat(100)).unwrap();
        let inner: String = chain(96)
            .lines()
            .map(|line| format!("    {line}\n"))
            .collect();
        super::check(&format!("try:\n{inner}{}", handler.repeat(96))).unwrap();
    }

    #[test]
    fn finally_updates_only_breaks_that_pass_through_it() {
        let source = concat!(
            "def choose(run: bool, early: bool) -> str:\n",
            "    while run:\n",
            "        if early:\n",
            "            word = 'early'\n",
            "            break\n",
            "        try:\n",
            "            break\n",
            "        finally:\n",
            "            word = 'late'\n",
            "    else:\n",
            "        word = 'else'\n",
            "    return word\n",
        );
        super::check(source).unwrap();
        let missing = source.replace("word = 'early'", "pass");
        let ir = compile(
            &format!("{missing}print(choose(True, True))\n"),
            &CompileOptions::default(),
        )
        .unwrap();
        let kind = crate::frontend::exception_kind("UnboundLocalError").unwrap();
        assert!(ir.contains(&format!("call ptr @imre_exception_new(i32 {kind},")));
    }

    #[test]
    fn joins_elif_exits_through_an_exhaustive_type_guard() {
        let source = concat!(
            "def choose(value: str | bytes) -> str:\n",
            "    if isinstance(value, str):\n",
            "        answer = value\n",
            "    elif isinstance(value, bytes):\n",
            "        answer = value.decode()\n",
            "    else:\n",
            "        pass\n",
            "    return answer\n",
        );
        super::check(source).unwrap();
        let missing = source.replace("answer = value.decode()", "pass");
        assert!(super::check(&missing).is_err());
    }

    #[test]
    fn joins_chained_comparison_exits_after_the_first_two_operands() {
        let source = "def check(value: int) -> int:\n    (first := value) == (second := value) < (last := value)\n    return first + second\n";
        super::check(source).unwrap();
        assert!(super::check(&source.replace("first + second", "first + last")).is_err());
    }

    #[test]
    fn a_nonreturning_rhs_leaves_the_handler_store_unconstrained() {
        let source = concat!(
            "def stop() -> None:\n",
            "    raise AttributeError('from stop')\n",
            "def work() -> None:\n",
            "    try:\n",
            "        lines = stop()\n",
            "    except AttributeError:\n",
            "        lines = ['value']\n",
            "    print(lines)\n",
            "work()\n",
        );
        super::check(source).unwrap();
        let declared = source.replace("    try:", "    lines: str\n    try:");
        assert!(
            super::check(&declared)
                .unwrap_err()
                .contains("expected str, got list[str]")
        );
        let unbound = source.replace("lines = ['value']", "pass");
        let ir = compile(&unbound, &CompileOptions::default()).unwrap();
        let kind = crate::frontend::exception_kind("UnboundLocalError").unwrap();
        assert!(ir.contains(&format!("call ptr @imre_exception_new(i32 {kind},")));
    }

    #[test]
    fn joins_only_falling_exception_handler_exits() {
        let source = "def choose(value: int) -> str:\n    try:\n        if value == 0:\n            raise ValueError('zero')\n        raise IndexError('one')\n    except ValueError:\n        word = 'zero'\n    except IndexError:\n        return 'one'\n    return word\n";
        super::check(source).unwrap();
        let missing = source.replace("return 'one'", "pass");
        assert!(super::check(&missing).is_err());
    }

    #[test]
    fn key_sort_checks_the_detached_list_before_using_it() {
        let source = concat!(
            "def key(word: str) -> int:\n",
            "    print(word)\n",
            "    return len(word)\n",
            "values = ['bb', 'a']\n",
            "values.sort(key=key)\n",
        );
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let (_, after_call) = llvm.split_once("call ptr @imre_sort_detach(").unwrap();
        assert!(
            after_call
                .lines()
                .nth(1)
                .unwrap()
                .contains("call i32 @imre_error_pending()")
        );
    }

    #[test]
    fn sealed_exception_fields_keep_runtime_guards_and_reject_unknown_attributes() {
        let llvm = compile(
            "def fields(error: Exception) -> tuple[int, list[str], str, str, str]:\n    return error.returncode, error.cmd, error.stdout, error.output, error.stderr\n",
            &CompileOptions::default(),
        ).unwrap();
        assert!(llvm.contains("call i64 @imre_subprocess_error_field"));
        assert!(llvm.contains("call i32 @imre_error_pending"));
        for source in [
            "def field(error: Exception) -> int:\n    return error.pid\n",
            "def field(text: str) -> str:\n    return text.stdout\n",
            "import subprocess\nsubprocess.unknown()\n",
            "def field(error: Exception) -> None:\n    error.stdout = 'replacement'\n",
            "if False:\n    print('text'.stdout)\n",
        ] {
            assert!(
                compile(source, &CompileOptions::default()).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn deadline_exceptions_keep_exact_byte_fields_through_category_proofs() {
        let llvm = compile(
            include_str!("../../../tests/fixtures/processes/timeouts.py"),
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(llvm.contains("call ptr @imre_run_config"));
        assert!(llvm.contains("call i64 @imre_subprocess_timeout_field"));
        compile(
            include_str!("../../../tests/fixtures/processes/timeout_arguments.py"),
            &CompileOptions::default(),
        )
        .unwrap();
    }

    #[test]
    fn sealed_imports_work_without_filesystem_modules() {
        #[cfg(unix)]
        super::check("import _signal\n").unwrap();

        let source = r#"
import sys as process
from typing import TextIO as Stream
from io import UnsupportedOperation as WrongMode

def first(stream: Stream) -> str:
    try:
        with stream as current:
            return current.read()
    except WrongMode:
        return str(process.argv[0])
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("define i32 @main(i32 %argc, ptr %argv)"));
        assert!(llvm.contains("call void @imre_args_init(i32 %argc, ptr %argv)"));
        assert_eq!(llvm.matches("call void @imre_args_clear()").count(), 1);
    }

    #[test]
    fn limits_semantic_snapshots_for_loop_transfers() {
        let mut source = String::from("def check(value: int) -> None:\n");
        for slot in 0..6_000 {
            source.push_str(&format!("    a{slot} = 0\n"));
        }
        for transfer in ["break", "continue"] {
            let body = format!("        if value: {transfer}\n").repeat(3_000);
            let error = super::check(&format!("{source}    while value:\n{body}")).unwrap_err();
            assert!(
                error.contains("loop transfers exceed the flow analysis limit"),
                "{error}"
            );
        }
    }

    #[test]
    fn limits_match_flow_snapshots_within_the_enclosing_scope() {
        let locals: String = (0..4000).map(|i| format!("    a{i}=0\n")).collect();
        let case = "        case 0: pass\n";
        let wide = case.repeat(600);
        let header = "def big(value: int) -> None:\n";
        let subject = "    match value:\n";
        let error = super::check(&format!("{header}{locals}{subject}{wide}")).unwrap_err();
        assert!(
            error.contains("match statement exceeds the flow analysis limit"),
            "{error}"
        );
        super::check(&format!(
            "{header}{locals}{subject}{case}def small(value: int) -> None:\n{subject}{wide}"
        ))
        .unwrap();
    }

    #[test]
    fn context_manager_depth_counts_flat_and_nested_items() {
        let managers = |n| vec!["f"; n].join(", ");
        let file = "f = open('/dev/null', 'rb')\n";
        let flat = format!("{file}with {}:\n    pass\n", managers(10_000));
        let nested = format!(
            "{file}with {}:\n    with {}:\n        pass\n",
            managers(60),
            managers(60)
        );
        for source in [flat, nested] {
            let error = super::check(&source).unwrap_err();
            assert!(
                error.contains("context manager nesting exceeds 96 levels"),
                "{error}"
            );
        }
        let sequential = format!("{file}{}", "with f, f:\n    pass\n".repeat(100));
        super::check(&sequential).unwrap();
    }

    #[test]
    fn materializing_a_stored_map_repairs_the_incremental_check() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.py");
        let source = r#"
def twice(value: int) -> int:
    return 2 * value

cursor = map(twice, [1, 2], strict=True)
print(next(cursor), bytes(cursor))
"#;
        let mut compiler = super::IncrementalCompiler::default();
        std::fs::write(&path, source).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:5:10:")
                && error.contains("iterator values require an immediate"),
            "{error}"
        );

        let values = source.replace(
            "cursor = map(twice, [1, 2], strict=True)\nprint(next(cursor), bytes(cursor))",
            "values = list(map(twice, [1, 2]))\nprint(values)",
        );
        std::fs::write(&path, &values).unwrap();
        compiler.check_file(&path, None).unwrap();
        std::fs::write(&path, format!("{values}twice('bad')\n")).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:7:7: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn module_functions_take_precedence_over_builtin_calls() {
        let source = r#"
import builtins

def print(value: int) -> int:
    return value + 1

def sorted(value: int) -> list[int]:
    return [value]

def result() -> list[int]:
    increment = print
    return sorted(increment(print(40)))

builtins.print(result()[0])
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call i64 @fn_"));
    }

    #[test]
    fn generic_io_annotations_use_typed_stream_reads() {
        let source = r#"
import typing
from typing import IO as Stream

def text(stream: Stream[str]) -> str:
    return stream.readline()

def binary(stream: typing.IO[bytes]) -> bytes:
    return stream.readline()
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call ptr @imre_text_readline("));
        assert!(llvm.contains("call ptr @imre_binary_readline("));
    }

    #[test]
    fn file_iterators_pull_typed_lines_and_keep_reads_in_the_loop() {
        let source = r#"
from gzip import open

def scan(path: str) -> list[str]:
    with open(path, "rt", encoding="utf-8") as stream:
        return [line for line in stream if line]

def first(path: str) -> bytes:
    with open(path, "rb") as stream:
        chunk = stream.read(1)
        for line in stream:
            return chunk + line
        return chunk
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        for operation in [
            "gzip_open",
            "text_readline",
            "binary_read_size",
            "binary_readline",
        ] {
            assert!(
                llvm.contains(&format!("call ptr @imre_{operation}(")),
                "{operation}"
            );
        }
        assert!(!llvm.contains("call ptr @imre_text_read("));
        assert!(!llvm.contains("call ptr @imre_str_splitlines("));
    }

    #[test]
    fn unused_intrinsic_import_does_not_initialize_arguments() {
        let llvm = compile("import sys\nprint(1)\n", &CompileOptions::default()).unwrap();
        assert!(llvm.contains("define i32 @main()"));
        assert!(!llvm.contains("call void @imre_args_init"));
        assert!(!llvm.contains("call void @imre_args_clear"));
    }

    #[test]
    fn nested_finally_emission_stays_bounded() {
        fn indent(body: &str) -> String {
            body.lines().map(|line| format!("    {line}\n")).collect()
        }
        fn program(depth: usize, nested_cleanup: bool) -> String {
            let mut body = "pass\n".to_owned();
            for _ in 0..depth {
                let nested = indent(&body);
                body = if nested_cleanup {
                    format!("try:\n    int(text)\nfinally:\n{nested}")
                } else {
                    format!("try:\n{nested}finally:\n    int(text)\n")
                };
            }
            format!("def f(text: str) -> None:\n{}f('1')\n", indent(&body))
        }
        let options = CompileOptions::default();
        let shallow = compile(&program(8, false), &options).unwrap();
        let deep = compile(&program(12, false), &options).unwrap();
        assert!(deep.len() < 2 * shallow.len());
        let nested = compile(&program(14, true), &options).unwrap();
        assert_eq!(nested.matches("call i64 @imre_int_parse(").count(), 14);
        for line in (3..=42).step_by(3) {
            assert!(
                nested.lines().any(|instruction| {
                    instruction.contains("call ptr @imre_exception_at_frame(ptr null")
                        && instruction.contains(&format!(", i64 1, i32 {line},"))
                }),
                "missing protected conversion at line {line}"
            );
        }
        assert!(nested.len() < 2 * deep.len());
    }

    #[test]
    fn loop_else_joins_break_assignments_after_finally() {
        let source = r#"
def search(values: list[int]) -> int:
    for value in values:
        if value > 0:
            found = value
            break
    else:
        found = -1
    return found

def final_assignment(values: list[int]) -> int:
    for value in values:
        try:
            break
        finally:
            found = value
    else:
        found = -1
    return found

def overridden_break(values: list[int]) -> int:
    for value in values:
        try:
            break
        finally:
            continue
    else:
        found = -1
    return found

def present_after_exhaustion(value: int | None) -> int:
    while value is None:
        value = 1
    else:
        return value + 1
"#;
        compile(source, &CompileOptions::default()).unwrap();
    }

    #[test]
    fn a_discarded_exception_call_cannot_hide_an_unsupported_initializer() {
        let directory = tempfile::tempdir().unwrap();
        let main = directory.path().join("main.py");
        std::fs::write(
            directory.path().join("model.py"),
            "class Defect(ValueError):\n    def __init__(self, line=None):\n        if line is not None:\n            super().__init__(line)\n        self.line = line\n        print(line)\n",
        )
        .unwrap();
        std::fs::write(&main, "from model import Defect\nDefect()\nprint(17)\n").unwrap();
        let error = super::compile_file(&main, None, &CompileOptions::default())
            .err()
            .unwrap();
        assert!(error.contains("model.py:1:1:"), "{error}");
    }

    #[test]
    fn failed_initializers_report_the_same_operation_in_local_and_installed_source() {
        let project = tempfile::tempdir().unwrap();
        let site = tempfile::tempdir().unwrap();
        let entry = project.path().join("main.py");
        std::fs::write(&entry, "from helper import read\nread(0)\n").unwrap();
        let options = CompileOptions {
            extension_paths: vec![site.path().to_owned()],
            reachable_only: true,
            ..CompileOptions::default()
        };
        for root in [site.path(), project.path()] {
            std::fs::write(
                root.join("helper.py"),
                "import pkgutil\ndata = pkgutil.get_data(__name__, 'data.bin')\ndef read(i):\n    print(data[i])\n",
            )
            .unwrap();
            let error = super::check_file_with_options(&entry, None, &options).unwrap_err();
            assert!(
                error.contains("helper.py:2:8: Imre: pkgutil.get_data"),
                "{error}"
            );
            assert_eq!(
                super::compile_file(&entry, None, &options).err().unwrap(),
                error
            );
        }
    }

    #[test]
    fn an_installed_exception_class_read_checks_the_selected_attribute() {
        let directory = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let entry = directory.path().join("main.py");
        std::fs::write(
            &entry,
            "from helper import project\nprint(project(ValueError('test'), 3))\n",
        )
        .unwrap();
        std::fs::write(
            installed.path().join("helper.py"),
            "def project(error: BaseException, n: int) -> int:\n    module = type(error).__module__\n    return n * 31415927\n",
        )
        .unwrap();
        let options = CompileOptions {
            extension_paths: vec![installed.path().to_owned()],
            ..CompileOptions::default()
        };
        super::compile_file(&entry, None, &options).unwrap();
        std::fs::write(
            installed.path().join("helper.py"),
            "def project(error: BaseException, n: int) -> int:\n    module = type(error).__bases__\n    return n * 31415927\n",
        ).unwrap();
        let error = super::compile_file(&entry, None, &options).err().unwrap();
        assert!(
            error.contains("helper.py:2:14:") && error.contains("field access"),
            "{error}"
        );
    }

    #[test]
    fn incremental_checks_distinguish_exception_class_attributes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.py");
        std::fs::write(
            &path,
            "try:\n    int('bad')\nexcept ValueError as error:\n    cls = type(error)\n    print(cls.__name__)\n",
        )
        .unwrap();
        let mut compiler = super::IncrementalCompiler::default();
        compiler.check_file(&path, None).unwrap();
        let original = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, original.replace("__name__", "__bases__")).unwrap();
        let error = compiler.check_file(&path, None).unwrap_err();
        assert!(
            error.contains("main.py:5:11:") && error.contains("field access"),
            "{error}"
        );
        std::fs::write(&path, original).unwrap();
        compiler.check_file(&path, None).unwrap();
    }

    #[test]
    fn handler_flow_checks_unbound_reads_unless_the_handler_always_raises() {
        let source = r#"
class Policy:
    def stop(self, value: str) -> None:
        "Report a rejected value."
        raise ValueError(value)

def parse(policy: Policy, text: str) -> int:
    try:
        parsed = int(text)
    except ValueError:
        policy.stop(text)
    return parsed
"#;
        super::check(source).unwrap();

        let conditional = source.replace(
            "        raise ValueError(value)",
            "        if value:\n            raise ValueError(value)",
        );
        let overridden = format!(
            "{source}\nclass Continue(Policy):\n    def stop(self, value: str) -> None:\n        pass\n"
        );
        let kind = crate::frontend::exception_kind("UnboundLocalError").unwrap();
        let guard = format!("call ptr @imre_exception_new(i32 {kind},");
        for (program, constructor, needs_guard) in [
            (source, "Policy", false),
            (conditional.as_str(), "Policy", true),
            (overridden.as_str(), "Continue", true),
        ] {
            let program = format!("{program}\nprint(parse({constructor}(), ''))\n");
            let ir = compile(&program, &CompileOptions::default()).unwrap();
            assert_eq!(ir.contains(&guard), needs_guard, "{program}");
        }
    }

    #[test]
    fn a_later_iteration_can_read_a_deleted_local() {
        let source = "\
def invalid(items: list[int]) -> int:
    value = 3
    for item in items:
        if item > 0:
            return value
        del value
    return 0
";
        let error = super::check(source).unwrap_err();
        assert!(
            error.contains("5:20: Imre: local may be uninitialized on this path"),
            "{error}"
        );
    }

    #[test]
    fn loop_break_does_not_restore_a_deleted_exception_target() {
        let deleted = r#"
def invalid(values: list[int]) -> str:
    caught = ValueError("old")
    for value in values:
        try:
            raise ValueError("new")
        except ValueError as caught:
            break
    else:
        caught = ValueError("empty")
    return str(caught)
"#;
        let error = compile(deleted, &CompileOptions::default()).unwrap_err();
        assert!(
            error.contains("local may be uninitialized on this path"),
            "{error}"
        );
    }
}
