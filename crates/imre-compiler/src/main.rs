use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

mod build_cache;
mod build_output;
mod cli;
#[cfg(all(target_os = "linux", not(test)))]
mod closed_stdio;
mod python_command;
#[cfg(unix)]
mod run_program;
mod wasi_support;
mod wasm_parts;
mod wheel;

use build_output::BuildOutput;
use cli::{BuildOptions, Relro};
use imre_compiler::packaged_stdlib_zip;

#[derive(Clone, Copy, Default)]
enum Allocator {
    #[default]
    System,
    Jemalloc,
}

const JEMALLOC_RUNTIME: &str = "libimre_runtime_jemalloc.a";
const PYTHON_HEADER: &str = include_str!("../../imre-runtime/include/Python.h");

#[cfg(feature = "managed-dotnet")]
mod dotnet_target;

const USAGE: &str = "Usage: imre check SOURCE.py [--module-root DIRECTORY] [--extension-path DIRECTORY] [--site-packages DIRECTORY] [--include-module MODULE] [--reachable-only] [--strict] [--entry-profile FILE] [--watch | -w] [--all-blockers] [--blockers-json FILE]
       imre [--include-module MODULE] [-I] [-E] [-P] [-s] [-S] [-B] [-O] [-u] [-W OPTION] [-X frozen_modules[=on|off]] [-X faulthandler] [-X tracemalloc[=NFRAME]] [-X utf8[=0|1]] [-X warn_default_encoding] [-X context_aware_warnings=0|1] (-c CODE | -m MODULE | SCRIPT) [PROGRAM_ARGUMENTS...]
       On Linux, -X cpu_count=N|default sets the number of logical CPUs.
       imre extension-header
       imre build-target [--output-dir DIRECTORY]
       imre wheel PROJECT [--out-dir DIR] [--overlay DIR] [--python PYTHON]
       imre build (SOURCE.py | -m MODULE) [-o OUTPUT] [BUILD OPTIONS]
       imre build SOURCE.py --target dotnet -o DIRECTORY [--module-root DIRECTORY]
       imre build SOURCE.py --target dotnet-aot -o DIRECTORY [--module-root DIRECTORY]
       imre run SOURCE.py [BUILD OPTIONS] [-- PROGRAM_ARGUMENTS...]

Build options:
  --module-root DIRECTORY  --runtime LIBRARY.a  --emit-llvm FILE.ll
  --reachable-only         Compile definitions reachable from program entry and module initialization
  --strict                 Refuse values and calls that need the dynamic fallback instead of compiling them
  --extension-path PATH       Search a directory or ZIP for Python modules, or a directory for Imre extensions (repeatable)
  --site-packages DIRECTORY   Search an installed site and its declarative .pth paths; reject executable .pth code (repeatable)
  --include-module MODULE    Link a source module for runtime import (repeatable)
  --clang CLANG  --opt-level 0|1|2|3  --sanitize  --no-cache  --whole-program
  -q, --quiet              Suppress build status
  -v, --verbose            Show individual module decisions
  --target TRIPLE  --lto-linker PATH  --allocator system|jemalloc
  --gc-sections (default)  --no-gc-sections  --verbose-link
  -C relro-level=full|partial|off (Linux, default full)
  -C strip=debuginfo|none (WebAssembly, default debuginfo: ship modules without DWARF)
  -C link-arg=ARG (repeatable, passes one argument to Clang)

Build writes the executable to the current directory using the source filename without its extension.
Check --watch reports each revision to stderr until interrupted.
Check --all-blockers lists every construct the import closure cannot compile, not only the first; --blockers-json FILE (or -) writes the list and a per-module summary as JSON.
Build and run share cached module objects and executables on supported native Linux toolchains.
Use --whole-program to optimize all modules together.
Use --entry-profile FILE to compile selected branches and reject excluded modes at runtime.
Override the cache location with IMRE_CACHE_DIR or bypass it with --no-cache.
Run passes arguments after -- to the program.
Build does not accept program arguments; pass them when running the saved image.
ThinLTO (--lto-linker) requires explicit --runtime and --target.
Build and run read IMREFLAGS (whitespace-separated) before command-line options.
IMRE_ENCODED_FLAGS (ASCII 0x1f-separated) takes precedence over IMREFLAGS.";

/// Print one line per blocker, or the JSON report, and fail when there is any.
fn report_blockers(
    report: &imre_compiler::BlockerReport,
    json: Option<&Path>,
) -> Result<ExitCode, String> {
    let to_stdout = json.is_some_and(|path| path == Path::new("-"));
    if to_stdout {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, report)
            .map_err(|e| e.to_string())
            .and_then(|()| writeln!(out).map_err(|e| e.to_string()))?;
    } else {
        if let Some(path) = json {
            let mut text = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
            text.push('\n');
            std::fs::write(path, text)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        }
        let mut out = std::io::stdout().lock();
        for blocker in &report.blockers {
            writeln!(out, "{blocker}").map_err(|e| e.to_string())?;
        }
    }
    let counted = |count: usize, noun: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {noun}{plural}")
    };
    let compiled = report.modules.iter().filter(|m| m.compiled).count();
    eprintln!(
        "imre: {}, {}; no blocker in {compiled} of {}",
        counted(report.count(), "blocker"),
        counted(report.blockers.len() - report.count(), "cascade"),
        counted(report.modules.len(), "module"),
    );
    if !report.complete {
        eprintln!(
            "imre: the search stopped at a diagnostic it could not take out; later blockers are not listed"
        );
    }
    Ok(if report.blockers.is_empty() && report.complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let mut args = std::env::args_os()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let command = args.next().ok_or(USAGE)?;
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if command == "--version" {
        println!("imre {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if command == "--emit-bundled-stdlib" {
        if args.next().is_some() {
            return Err("--emit-bundled-stdlib takes no arguments".into());
        }
        std::io::stdout()
            .lock()
            .write_all(packaged_stdlib_zip())
            .map_err(|e| e.to_string())?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "--emit-bundled-provider-ir" {
        let dir = args.next().ok_or("expected a provider output directory")?;
        if args.next().is_some() {
            return Err("expected a single provider output directory".into());
        }
        imre_compiler::write_bundled_provider_ir(Path::new(&dir))?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "build-target" {
        return wheel::report(args);
    }
    if command == "wheel" {
        return wheel::run(args);
    }
    if command == "extension-header" {
        if args.next().is_some() {
            return Err("imre extension-header takes no arguments".into());
        }
        print!("{PYTHON_HEADER}");
        return Ok(ExitCode::SUCCESS);
    }
    let (build_options, execute) = if command == "build" || command == "check" || command == "run" {
        if args
            .peek()
            .is_some_and(|arg| arg == "--help" || arg == "-h")
        {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        (BuildOptions::parse(&command, &mut args)?, command == "run")
    } else if command.as_encoded_bytes().starts_with(b"-")
        || Path::new(&command).is_file()
        || Path::new(&command).is_dir()
        || imre_compiler::is_zip_path(Path::new(&command))
        || Path::new(&command)
            .extension()
            .is_some_and(|ext| ext == "py")
        || command.as_encoded_bytes().ends_with(b".pyc")
    {
        let (invocation, include_modules) = match python_command::parse(command.clone(), &mut args)
        {
            Ok(value) => value,
            Err(python_command::ParseError::Usage(message)) => {
                eprintln!("{message}");
                return Ok(ExitCode::from(2));
            }
            Err(python_command::ParseError::FatalStartup(message)) => {
                eprintln!("{message}");
                return Ok(ExitCode::FAILURE);
            }
            Err(python_command::ParseError::FatalCore(message)) => {
                eprintln!("{message}");
                #[cfg(unix)]
                {
                    // SAFETY: pthread_self returns the calling thread without transferring ownership.
                    let tid = unsafe { libc::pthread_self() } as usize;
                    let width = 2 * std::mem::size_of::<usize>();
                    let mut thread_name = String::new();
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    {
                        let mut buf = [0 as libc::c_char; 64];
                        // SAFETY: buf provides its entire capacity and pthread_getname_np NUL-terminates on success.
                        if unsafe {
                            libc::pthread_getname_np(tid as _, buf.as_mut_ptr(), buf.len())
                        } == 0
                            && buf[0] != 0
                        {
                            // SAFETY: the successful call wrote a NUL-terminated name.
                            let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
                            thread_name = format!(" [{}]", name.to_string_lossy());
                        }
                    }
                    eprintln!(
                        "Current thread 0x{tid:0width$x}{thread_name} (most recent call first):"
                    );
                }
                eprintln!("  <no Python frame>");
                return Ok(ExitCode::FAILURE);
            }
            Err(python_command::ParseError::ContextWarnings(message)) => {
                eprintln!(
                    "Fatal Python error: config_init_context_aware_warnings: {message}\nPython runtime state: preinitialized\n"
                );
                return Ok(ExitCode::FAILURE);
            }
        };
        if let python_command::Invocation::Script { path, .. } = &invocation
            && let Err(error) = std::fs::metadata(path)
            && !imre_compiler::is_zip_path(path)
        {
            eprintln!("imre: can't open file '{}': {error}", path.display());
            return Ok(ExitCode::from(2));
        }
        let uses_argument_source = |source: &str| {
            ["exec", "import_module", "find_spec", "addsitedir"]
                .iter()
                .any(|name| source.contains(name))
        };
        let links_argument_source = args.peek().is_some()
            && match &invocation {
                python_command::Invocation::Command(command) => {
                    uses_argument_source(&command.source)
                }
                python_command::Invocation::Script { path, .. } if path.is_file() => {
                    std::fs::read_to_string(path).is_ok_and(|source| uses_argument_source(&source))
                }
                _ => false,
            };
        let mut options = BuildOptions::for_python(invocation)?;
        options.compile.include_modules.extend(include_modules);
        if links_argument_source {
            options.compile.launcher_arguments =
                args.clone().map(|arg| arg.into_string().ok()).collect();
        }
        (options, true)
    } else {
        return Err(USAGE.to_owned());
    };
    let BuildOptions {
        source_path,
        help,
        watch,
        all_blockers,
        blockers_json,
        no_cache,
        whole_program,
        verbosity,
        output,
        runtime,
        llvm_path,
        module_root,
        lto_linker,
        target,
        allocator,
        clang,
        optimization,
        compile: mut options,
        link,
    } = build_options;
    if help {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let source_path = source_path.ok_or(USAGE)?;
    let native_aot = target.as_deref() == Some(OsStr::new("dotnet-aot"));
    if native_aot || target.as_deref() == Some(OsStr::new("dotnet")) {
        if command != "build" || options.module_entry.is_some() {
            return Err("the experimental .NET target requires imre build SOURCE.py".to_owned());
        }
        #[cfg(not(feature = "managed-dotnet"))]
        return Err("the .NET target requires the managed-dotnet Cargo feature".to_owned());
        #[cfg(feature = "managed-dotnet")]
        {
            if runtime.is_some()
                || llvm_path.is_some()
                || lto_linker.is_some()
                || allocator.is_some()
                || options.address_sanitizer
                || !link.args.is_empty()
                || link.keep_dead_code
            {
                return Err(
                    "native code generation and linker options are unavailable for .NET".to_owned(),
                );
            }
            let output = output.ok_or("the .NET target requires -o DIRECTORY")?;
            dotnet_target::package(
                &source_path,
                module_root.as_deref(),
                &output,
                &options,
                native_aot,
            )?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    let target_os = target_os(target.as_deref());
    options.target_os = Some(target_os);
    if command == "check" {
        if all_blockers {
            if watch {
                return Err("--all-blockers cannot be combined with --watch".to_owned());
            }
            return report_blockers(
                &imre_compiler::all_blockers(&source_path, module_root.as_deref(), &options),
                blockers_json.as_deref(),
            );
        }
        if watch {
            imre_compiler::IncrementalCompiler::default().watch_file_with_options(
                &source_path,
                module_root.as_deref(),
                &options,
                |result| match result {
                    Ok(()) => eprintln!("Check passed"),
                    Err(error) => eprintln!("{error}\nCheck failed"),
                },
            )?;
        } else {
            let mut notes = Vec::new();
            let checked = imre_compiler::check_file_with_notes(
                &source_path,
                module_root.as_deref(),
                &options,
                &mut notes,
            );
            for note in &notes {
                eprintln!("{note}");
            }
            checked?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !cfg!(any(
        all(target_os = "linux", target_pointer_width = "64"),
        all(target_os = "macos", target_arch = "aarch64"),
    )) {
        return Err("Imre supports 64-bit Linux and Apple Silicon macOS hosts".to_owned());
    }
    let run_directory = execute
        .then(tempfile::tempdir)
        .transpose()
        .map_err(|error| error.to_string())?;
    let output = match &run_directory {
        Some(directory) => directory.path().join("program"),
        None => output
            .or_else(|| match options.module_entry.as_deref() {
                Some(name) => name
                    .rsplit('.')
                    .next()
                    .filter(|leaf| !leaf.is_empty())
                    .map(PathBuf::from),
                None => source_path.file_stem().map(PathBuf::from),
            })
            .ok_or("Could not infer an executable name from the source path; pass -o OUTPUT.")?,
    };
    #[cfg(unix)]
    let child_disposition = options
        .python_startup()
        .is_some()
        .then(run_program::CompileChildren::prepare)
        .transpose()
        .map_err(|error| format!("Could not prepare compiler child waits: {error}"))?;
    if lto_linker.is_some() && (runtime.is_none() || target.is_none()) {
        return Err("--lto-linker requires explicit --runtime and --target".to_owned());
    }
    let lto_linker = lto_linker
        .map(|path| {
            if !path.is_file() {
                return Err(format!(
                    "ThinLTO linker is not an existing file: {}",
                    path.display()
                ));
            }
            // Linker symlinks such as ld.lld select a flavor through argv[0].
            // Resolve identities below, but preserve that name when invoking it.
            std::path::absolute(&path).map_err(|error| {
                format!(
                    "Could not resolve ThinLTO linker {}: {error}",
                    path.display()
                )
            })
        })
        .transpose()?;
    let linux = cfg!(target_os = "linux") && target_os == "linux";
    let runtime = runtime_archive(runtime, allocator, linux, options.address_sanitizer)?;
    let runtime_is_file = runtime.is_file();
    let mut progress = BuildOutput::new(verbosity);
    let label = if execute { &source_path } else { &output };
    let bundled = clang
        .is_none()
        .then(build_cache::NativeToolchain::bundled)
        .flatten();
    let bundled_native = bundled
        .as_ref()
        .filter(|_| target.as_deref().is_none_or(native_linux_gnu_target));
    let native_link = target.is_none() && lto_linker.is_none() && link.args.is_empty();
    let native_objects = target.is_none() && lto_linker.is_none() && llvm_path.is_none();
    let native = if runtime_is_file
        && native_link
        && native_objects
        && clang.is_none()
        && !options.address_sanitizer
    {
        build_cache::native_toolchain(&runtime, bundled_native)
    } else {
        None
    };
    let split = !whole_program
        && native_objects
        && (native.is_some()
            || clang.is_some()
            || bundled.is_some()
            || options.address_sanitizer
            || std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join("clang-18").is_file())
            }));
    if split && linux {
        options.bundled_provider_archive =
            build_cache::provider_archive(&optimization, options.address_sanitizer);
    }
    let run_image = |directory, boxed_imports| {
        #[cfg(unix)]
        if boxed_imports && let Some(path) = &options.stdlib_fallback {
            build_cache::prepare_stdlib_archive(path).map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        if let Some(disposition) = child_disposition {
            disposition
                .restore()
                .map_err(|error| format!("Could not restore SIGCHLD: {error}"))?;
        }
        run_program(
            &output,
            directory,
            boxed_imports,
            &source_path,
            args,
            options.python_startup().map(|(flags, _)| flags),
        )
    };
    let native_lld = if lto_linker.is_some()
        || link.args.iter().any(|arg| {
            arg.as_encoded_bytes().starts_with(b"-fuse-ld=")
                || arg.as_encoded_bytes().starts_with(b"--ld-path=")
        }) {
        None
    } else {
        bundled_native
            .or(native.as_ref())
            .and_then(|tools| tools.lld.as_deref())
    };
    let cache = native
        .as_ref()
        .filter(|_| !no_cache && !options.reachable_only)
        .and_then(|native| {
            build_cache::Cache::open(
                (&source_path, &options),
                module_root.as_deref(),
                &optimization,
                &runtime,
                native,
                split,
                &link,
            )
        });
    // A saved named entry must establish checked admission on every build. Keep
    // its object cache, but neither reuse nor publish an executable cache entry.
    let executable_cache = cache
        .as_ref()
        .filter(|_| !options.require_checked_module_entry && options.extension_paths.is_empty());
    if let Some(cache) = &cache {
        if identity(&output)?.starts_with(&cache.root) {
            return Err("output cannot overwrite the executable cache".into());
        }
        // A verbose link must invoke the driver so its printed command is accurate.
        if !link.verbose
            && let Some((file, sources)) = executable_cache.and_then(|cache| cache.lookup())
        {
            validate_paths(
                sources
                    .source_files()
                    .map(|(path, _, _)| path.as_path())
                    .chain(options.bundled_provider_archive.as_deref()),
                sources,
                &runtime,
                &output,
                None,
                native_lld,
                bundled.as_ref().map(|tools| tools.clang.as_path()),
            )?;
            warn_unsupported(target_os, target.as_deref(), sources, &options);
            build_cache::materialize(&file, &output).map_err(|e| e.to_string())?;
            build_cache::trace("hit");
            progress.cached(label);
            if let Some(directory) = run_directory {
                progress.running(&source_path);
                return run_image(directory, sources.boxed_imports);
            }
            return Ok(ExitCode::SUCCESS);
        }
        build_cache::trace(if link.verbose || executable_cache.is_none() {
            "relink"
        } else {
            "miss"
        });
    } else {
        build_cache::trace("bypass");
    }
    progress.compiling(&source_path, &optimization);
    let thin_units =
        lto_linker.is_some() && !whole_program && llvm_path.is_none() && !options.address_sanitizer;
    let layout = if thin_units {
        imre_compiler::CodegenLayout::ThinLto
    } else if split {
        imre_compiler::CodegenLayout::Split
    } else if native_link && !whole_program && options.address_sanitizer && llvm_path.is_some() {
        imre_compiler::CodegenLayout::SplitWithWhole
    } else {
        imre_compiler::CodegenLayout::Whole
    };
    let (
        imre_compiler::UnitCompilation {
            units,
            input_paths,
            source_inputs: mut sources,
            extension_archives,
        },
        whole_ir_dump,
    ) = imre_compiler::compile_file_with_layout(
        &source_path,
        module_root.as_deref(),
        &options,
        layout,
    )?;
    if !runtime_is_file {
        return Err(format!(
            "Runtime not found: {}. Build the workspace or pass --runtime.",
            runtime.display()
        ));
    }
    if target_os == "wasi" && !extension_archives.is_empty() {
        return Err("CPython-style extension modules are not supported on WASI".into());
    }
    warn_unsupported(target_os, target.as_deref(), &sources, &options);
    let (library_manifests, native_libraries) =
        extension_libraries(&extension_archives, &mut sources)?;
    // A wheel's -l flags may use implicit linker search directories beyond the
    // driver's recorded roots. Relink until those choices can be validated.
    sources.relink_site_wheel |= !native_libraries.is_empty();
    validate_paths(
        input_paths
            .iter()
            .chain(&extension_archives)
            .chain(
                options
                    .bundled_provider_archive
                    .as_ref()
                    .filter(|archive| !extension_archives.contains(archive)),
            )
            .chain(&library_manifests)
            .map(PathBuf::as_path),
        &sources,
        &runtime,
        &output,
        llvm_path.as_deref(),
        lto_linker.as_deref().or(native_lld),
        bundled.as_ref().map(|tools| tools.clang.as_path()),
    )?;
    if let (Some(path), Some(ir)) = (&llvm_path, whole_ir_dump) {
        std::fs::write(path, ir).map_err(|e| e.to_string())?;
    }
    let stage = executable_cache
        .filter(|_| !sources.relink_site_wheel)
        .and_then(|c| c.stage());
    let staged_output = stage.as_ref().map(|s| s.path().join("program"));
    let mut temporary = None;
    let mut scratch = None;
    let clang_driver = || match &bundled {
        Some(tools) => tools.driver(),
        None => Command::new(clang.as_deref().unwrap_or(OsStr::new("clang-18"))),
    };
    let native_inputs = match units {
        units if !split && units.len() == 1 => {
            let ir = wasi_entry(&units[0].llvm_ir, target_os);
            let ir: &str = &ir;
            let mut file = tempfile::Builder::new()
                .prefix("imre-")
                .suffix(".ll")
                .tempfile()
                .map_err(|e| e.to_string())?;
            file.write_all(ir.as_bytes()).map_err(|e| e.to_string())?;
            if let Some(path) = llvm_path {
                std::fs::write(path, ir).map_err(|e| e.to_string())?;
            }
            let input = file.path().to_owned();
            temporary = Some(file);
            vec![input]
        }
        units if thin_units => {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let mut inputs = Vec::with_capacity(units.len());
            for (i, unit) in units.into_iter().enumerate() {
                let path = dir.path().join(format!("unit-{i}.ll"));
                let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
                // LLVM uses source_filename in its internal symbol identities and module hash.
                let id = blake3::hash(unit.llvm_ir.as_bytes());
                writeln!(file, "source_filename = \"imre-{id}\"")
                    .and_then(|()| file.write_all(wasi_entry(&unit.llvm_ir, target_os).as_bytes()))
                    .map_err(|e| e.to_string())?;
                inputs.push(path);
            }
            scratch = Some(dir);
            inputs
        }
        units => {
            if stage.is_none() {
                scratch = Some(tempfile::tempdir().map_err(|e| e.to_string())?);
            }
            let dir = stage
                .as_ref()
                .or(scratch.as_ref())
                .expect("unit compilation has a staging directory");
            let objects = build_cache::compile_objects(
                &units,
                || {
                    native
                        .as_ref()
                        .map_or_else(&clang_driver, |tools| tools.driver())
                },
                &optimization,
                options.address_sanitizer,
                dir.path(),
                cache.as_ref().filter(|_| {
                    stage.is_some()
                        || options.require_checked_module_entry
                        || sources.relink_site_wheel
                        || !options.extension_paths.is_empty()
                }),
                |name, hit| progress.unit(name, hit),
            )?;
            progress.linking();
            objects
        }
    };
    let mut linker = clang_driver();
    if let Some(tools) = bundled_native {
        tools.native_link_paths(&mut linker);
    }
    if let Some(lld) = native_lld {
        let mut argument = OsString::from("--ld-path=");
        argument.push(lld);
        linker.arg(argument);
    } else if target_os == "linux"
        && target.is_none()
        && lto_linker.is_none()
        && !link.args.iter().any(|arg| {
            let arg = arg.as_encoded_bytes();
            arg.starts_with(b"-fuse-ld=") || arg.starts_with(b"--ld-path=")
        })
        && let Some(fast) = fast_linker()
    {
        let mut argument = OsString::from("--ld-path=");
        argument.push(fast);
        linker.arg(argument);
    }
    linker
        .arg(format!("-O{}", optimization.to_string_lossy()))
        .arg("-Wno-override-module")
        .args(&native_inputs)
        .args(&extension_archives)
        .arg(&runtime)
        .args(native_libraries);
    if let Some(stage) = &stage {
        let mut depfile = OsString::from("--dependency-file=");
        depfile.push(stage.path().join("link.d"));
        linker
            .env("TMPDIR", stage.path())
            .arg("-Xlinker")
            .arg(depfile);
        if native_lld.is_some()
            && let Ok(trace) = std::fs::File::create(stage.path().join("link.trace"))
        {
            linker.arg("-Wl,--trace").stdout(trace);
        }
    }
    match target_os {
        "macos" => {
            linker.arg("-liconv");
            if !link.keep_dead_code {
                linker.arg("-Wl,-dead_strip");
            }
        }
        "linux" => {
            linker.args(["-ldl", "-lpthread", "-lm", "-lrt", "-lutil"]);
            linker.arg(if link.keep_dead_code {
                "-Wl,--no-gc-sections"
            } else {
                "-Wl,--gc-sections"
            });
            linker.arg(match link.relro {
                Relro::Full => "-Wl,-z,relro,-z,now",
                Relro::Partial => "-Wl,-z,relro,-z,lazy",
                Relro::Off => "-Wl,-z,norelro",
            });
        }
        "wasi" => {
            // Fibers switch C/Rust shadow stacks through __stack_pointer
            // (wasm/fiber/README.md); the imre_fiber imports are merged in
            // after linking. With cooperative threads (wasm/coop) there is no
            // such global: the stack pointer lives in a thread context slot,
            // reached through env.__wasm_{get,set}_stack_pointer.
            linker.args([
                "-Wl,--export-if-defined=__stack_pointer",
                "-Wl,--export-if-defined=imre_fiber_entry",
                "-Wl,-z,stack-size=1048576",
            ]);
            // wasm32-wasip2's linker (wasm-component-ld) would wrap the module
            // in a component now; the fiber backend must be merged into the
            // core module first, so the component is made after that
            // (wasm/component.sh).
            // Optional runtime parts (large tables, the parser) are linked
            // only for programs whose sources need them (wasm_parts).
            let texts: Vec<String> = sources
                .files
                .iter()
                .filter_map(|(path, _, _)| std::fs::read_to_string(path).ok())
                .collect();
            linker.args(wasm_parts::link_args(texts.iter().map(String::as_str)));
            // A shipped module does not carry the runtime's DWARF (tens of MB).
            if !link.keep_debug_info {
                linker.arg("-Wl,--strip-debug");
            }
            if link_target_is_component(target.as_deref()) {
                // The component's canonical ABI allocates through cabi_realloc.
                linker.args(["-Wl,--skip-wit-component", "-Wl,--export-if-defined=cabi_realloc"]);
            }
            linker.arg(if link.keep_dead_code {
                "-Wl,--no-gc-sections"
            } else {
                "-Wl,--gc-sections"
            });
        }
        _ => {}
    }
    if options.address_sanitizer {
        linker.args(["-fsanitize=address", "-fno-omit-frame-pointer"]);
    }
    if let Some(path) = &lto_linker {
        let mut argument = OsString::from("-fuse-ld=");
        argument.push(path.as_os_str());
        linker.arg("-flto=thin").arg(argument);
        if optimization == "3" {
            // Runtime accessors cross a language boundary and exceed LLVM's
            // default import/inlining budgets even when their hot paths are small.
            linker.arg("-Wl,-mllvm,-import-instr-limit=1000,-mllvm,-inline-threshold=1000");
        }
    }
    if let Some(target) = target {
        let mut argument = OsString::from("--target=");
        argument.push(target);
        linker.arg(argument);
    }
    linker
        .args(&link.args)
        .arg("-o")
        .arg(staged_output.as_ref().unwrap_or(&output));
    let invoke = |driver: &mut Command| {
        // An unbundled Clang also needs to find its linker when PATH is absent.
        #[cfg(target_os = "linux")]
        if bundled.is_none() && std::env::var_os("PATH").is_none() {
            let path = option_env!("IMRE_DEFAULT_TOOL_PATH").unwrap_or("/bin:/usr/bin");
            if std::env::split_paths(OsStr::new(path)).any(|dir| !dir.is_absolute()) {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidInput,
                    "IMRE_DEFAULT_TOOL_PATH must contain only absolute directories",
                ));
            }
            driver.env("PATH", path);
        }
        if link.verbose {
            eprintln!("{driver:?}");
        }
        driver.status()
    };
    let status = match invoke(&mut linker) {
        Err(error)
            if clang.is_none() && bundled.is_none() && error.kind() == ErrorKind::NotFound =>
        {
            let mut fallback = Command::new("clang");
            invoke(fallback.args(linker.get_args())).map_err(|error| {
                format!(
                    "Could not run clang-18 or clang: {error}. Install Clang 18 or pass --clang PATH."
                )
            })?
        }
        result => result.map_err(|error| {
            format!(
                "Could not run {}: {error}",
                linker.get_program().to_string_lossy()
            )
        })?,
    };
    if !status.success() {
        return Err(format!("LLVM compilation/linking failed: {status}"));
    }
    let boxed_imports = sources.boxed_imports;
    if let (Some(cache), Some(stage), Some(file)) = (&cache, &stage, &staged_output) {
        build_cache::materialize(file, &output).map_err(|e| e.to_string())?;
        if cache
            .publish(
                sources,
                stage.path(),
                file,
                &output,
                &extension_archives,
                options.bundled_provider_archive.as_deref(),
            )
            .is_some()
        {
            build_cache::trace("store");
        }
    }
    progress.finished(label);
    if let Some(directory) = run_directory {
        progress.running(&source_path);
        drop(temporary);
        drop(scratch);
        drop(stage);
        return run_image(directory, boxed_imports);
    }
    Ok(ExitCode::SUCCESS)
}

/// Read only library names, never arbitrary driver or linker options, from a wheel.
/// Keep input manifests protected by the same output alias check as the archives.
fn extension_libraries(
    archives: &[PathBuf],
    sources: &mut imre_compiler::SourceInputs,
) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let mut manifests = Vec::new();
    let mut libraries = Vec::new();
    for archive in archives {
        let path = archive.with_extension("libs");
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                sources.missing.push(path);
                continue;
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if canonical.parent() != archive.parent() {
            return Err(format!(
                "link library manifest resolves outside the archive directory: {}",
                path.display()
            ));
        }
        let contents =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for name in contents.lines().filter(|line| !line.is_empty()) {
            if !name.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
                || !name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"._+-".contains(&ch))
            {
                return Err(format!(
                    "{}: invalid native link library name {name:?}",
                    path.display()
                ));
            }
            let arg = format!("-l{name}");
            if !libraries.contains(&arg) {
                libraries.push(arg);
            }
        }
        sources.files.push((
            path.clone(),
            canonical,
            blake3::hash(contents.as_bytes()).to_hex().to_string(),
        ));
        manifests.push(path);
    }
    Ok((manifests, libraries))
}

fn validate_paths<'a>(
    sources: impl Iterator<Item = &'a Path>,
    inputs: &imre_compiler::SourceInputs,
    runtime: &'a Path,
    output: &'a Path,
    llvm_path: Option<&'a Path>,
    linker: Option<&'a Path>,
    clang: Option<&'a Path>,
) -> Result<(), String> {
    let collision =
        "All source modules, runtime, linker, executable, and LLVM output must have distinct paths";
    let mut declarations: std::collections::HashSet<_> = inputs
        .declaration_files
        .iter()
        .map(|(p, _, _)| p.as_path())
        .collect();
    let mut seen = std::collections::HashMap::new();
    for path in sources {
        // Distinct declarations may share a file with each other or with an executed module.
        let key = file_identity(path)?;
        if declarations.remove(path) {
            seen.entry(key).or_insert(false);
        } else if seen.insert(key, true) == Some(true) {
            return Err(collision.to_owned());
        }
    }
    for path in [Some(runtime), Some(output), llvm_path, linker, clang]
        .into_iter()
        .flatten()
    {
        if seen.insert(file_identity(path)?, true).is_some() {
            return Err(collision.to_owned());
        }
    }
    Ok(())
}

fn run_program(
    output: &Path,
    directory: tempfile::TempDir,
    boxed_imports: bool,
    source: &Path,
    args: impl Iterator<Item = OsString>,
    python: Option<&imre_compiler::CommandFlags>,
) -> Result<ExitCode, String> {
    #[cfg(unix)]
    let status = run_program::launch(output, directory, source, args, python, boxed_imports);
    #[cfg(not(unix))]
    let status = {
        let _directory = directory;
        Command::new(output).args(args).status()
    };
    status
        .map(|status| {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if python.is_some()
                && let Some(sig) = status.signal()
            {
                run_program::fatal_signals::propagate(sig);
            }
            program_exit_code(status)
        })
        .map_err(|e| format!("Could not run compiled {}: {e}", source.display()))
}

fn program_exit_code(status: ExitStatus) -> ExitCode {
    #[cfg(unix)]
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal));
    #[cfg(not(unix))]
    let code = status.code();
    ExitCode::from(code.unwrap_or(1) as u8)
}

/// A copied venv launcher can use the native tools and archives in its base installation.
fn installation_file(name: &str) -> std::io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let local = executable.with_file_name(name);
    if local.exists() {
        return Ok(local);
    }
    let version = imre_compiler::PYTHON_VERSION;
    let layout =
        imre_ast::layout::InterpreterLayout::new(&executable, (version.major, version.minor))?;
    Ok(layout.base_executable.with_file_name(name))
}

fn runtime_archive(
    runtime: Option<PathBuf>,
    allocator: Option<Allocator>,
    linux: bool,
    sanitize: bool,
) -> Result<PathBuf, String> {
    if let Some(path) = runtime {
        if allocator.is_some() {
            return Err("--runtime already selects the allocator. Omit --allocator.".to_owned());
        }
        if sanitize && path.file_name() == Some(OsStr::new(JEMALLOC_RUNTIME)) {
            return Err("--sanitize requires a system-allocator runtime".to_owned());
        }
        return Ok(path);
    }
    let allocator = match allocator {
        Some(Allocator::Jemalloc) if sanitize => {
            return Err("--allocator jemalloc is incompatible with --sanitize".to_owned());
        }
        Some(Allocator::Jemalloc) if !linux => {
            return Err("--allocator jemalloc requires a Linux target and host".to_owned());
        }
        _ if sanitize || !linux => Allocator::System,
        requested => requested.unwrap_or_default(),
    };
    let filename = match allocator {
        Allocator::System => "libimre_runtime.a",
        Allocator::Jemalloc => JEMALLOC_RUNTIME,
    };
    installation_file(filename).map_err(|error| error.to_string())
}

/// The release's startup objects and libraries match only its native GNU/Linux ABI.
fn native_linux_gnu_target(target: &OsStr) -> bool {
    let Some((arch, rest)) = target.to_str().and_then(|s| s.split_once('-')) else {
        return false;
    };
    arch == std::env::consts::ARCH
        && (rest == "linux-gnu"
            || rest
                .split_once('-')
                .is_some_and(|(_, os)| os == "linux-gnu"))
}

fn linux_target(target: &OsStr) -> bool {
    let Some(target) = target.to_str() else {
        return false;
    };
    // Clang accepts both arch-vendor-linux-env and arch-linux-env.
    let mut parts = target.split('-').skip(1);
    match (parts.next(), parts.next()) {
        (_, Some("linux")) => !parts.next().is_some_and(|abi| abi.starts_with("android")),
        (Some("linux"), None) => true,
        (Some("linux"), Some(abi)) => {
            abi.starts_with("gnu") || abi.starts_with("musl") || abi.starts_with("uclibc")
        }
        _ => false,
    }
}

/// wasi-libc's startup calls `__main_void`, or `__main_argc_argv` when the
/// program takes arguments. Clang's C frontend gives `main` those names; IR
/// bypasses it, so a WASI build renames the entry definition here.
fn wasi_entry<'a>(ir: &'a str, target_os: &str) -> std::borrow::Cow<'a, str> {
    if target_os != "wasi" {
        return ir.into();
    }
    ir.replacen("define i32 @main()", "define i32 @__main_void()", 1)
        .replacen(
            "define i32 @main(i32 %argc, ptr %argv)",
            "define i32 @__main_argc_argv(i32 %argc, ptr %argv)",
            1,
        )
        .into()
}

/// On WASI, warns about each use the program's own sources make of an API
/// that cannot work there (`wasi_support::UNSUPPORTED`). The build goes on.
fn warn_unsupported(
    target_os: &str,
    target: Option<&OsStr>,
    sources: &imre_compiler::SourceInputs,
    options: &imre_compiler::CompileOptions,
) {
    if target_os != "wasi" {
        return;
    }
    let target = target.map_or("WASI".into(), OsStr::to_string_lossy);
    for (path, identity, _) in &sources.files {
        // Bundled stdlib sources are the runtime's own concern.
        if options
            .stdlib_dir
            .as_ref()
            .is_some_and(|dir| identity.starts_with(dir) || path.starts_with(dir))
        {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(path) else {
            continue;
        };
        for warning in wasi_support::warnings(path, &source, &target) {
            eprintln!("{warning}");
        }
    }
}

/// wasm32-wasip2 and later link through wasm-component-ld, which makes a
/// component unless told otherwise.
fn link_target_is_component(target: Option<&OsStr>) -> bool {
    target
        .and_then(OsStr::to_str)
        .is_some_and(|triple| triple.starts_with("wasm32-wasip") && !triple.starts_with("wasm32-wasip1"))
}

fn target_os(target: Option<&OsStr>) -> &'static str {
    let Some(target) = target else {
        return std::env::consts::OS;
    };
    if linux_target(target) {
        "linux"
    } else if target.to_str().is_some_and(|triple| {
        triple
            .split('-')
            .skip(1)
            .any(|part| part.starts_with("darwin") || part.starts_with("macos"))
    }) {
        "macos"
    } else if target.to_str().is_some_and(|triple| {
        triple.starts_with("wasm32-") && triple.split('-').any(|part| part.starts_with("wasi"))
    }) {
        "wasi"
    } else {
        "unknown"
    }
}

fn identity(path: &Path) -> Result<PathBuf, String> {
    let mut absolute = std::path::absolute(path).map_err(|error| error.to_string())?;
    loop {
        match absolute.canonicalize() {
            Ok(resolved) => return Ok(resolved),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        let parent = absolute
            .parent()
            .ok_or("output path has no parent")?
            .canonicalize()
            .map_err(|error| error.to_string())?;
        // A dangling link names the file the build will create. Resolve its
        // target relative to the link's parent, including through other links.
        match absolute.read_link() {
            Ok(target) => absolute = parent.join(target),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(parent.join(absolute.file_name().ok_or("output path has no filename")?));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
enum FileIdentity {
    Path(PathBuf),
    #[cfg(unix)]
    Inode(u64, u64),
}

fn file_identity(path: &Path) -> Result<FileIdentity, String> {
    #[cfg(unix)]
    if let Ok(metadata) = path.metadata() {
        use std::os::unix::fs::MetadataExt;
        return Ok(FileIdentity::Inode(metadata.dev(), metadata.ino()));
    }
    identity(path).map(FileIdentity::Path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_link_inputs_match_the_native_arch_and_abi() {
        let arch = std::env::consts::ARCH;
        for (target, expected) in [
            (format!("{arch}-linux-gnu"), true),
            (format!("{arch}-unknown-linux-gnu"), true),
            (format!("{arch}-unknown-linux-musl"), false),
            (format!("{arch}-linux-gnux32"), false),
            ("other-unknown-linux-gnu".to_owned(), false),
        ] {
            assert_eq!(native_linux_gnu_target(OsStr::new(&target)), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn dangling_output_links_share_their_destinations_identity() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("links")).unwrap();
        symlink("../output", root.join("links/ir")).unwrap();
        symlink("links/ir", root.join("chain")).unwrap();
        let output = identity(&root.join("output")).unwrap();
        assert_eq!(identity(&root.join("links/ir")).unwrap(), output);
        assert_eq!(identity(&root.join("chain")).unwrap(), output);
        assert_ne!(identity(&root.join("other")).unwrap(), output);
        assert!(!output.exists());
    }

    #[test]
    fn allocator_selects_the_sibling_runtime() {
        for (allocator, linux, sanitize, filename) in [
            (None, true, false, "libimre_runtime.a"),
            (Some(Allocator::System), true, false, "libimre_runtime.a"),
            (Some(Allocator::Jemalloc), true, false, JEMALLOC_RUNTIME),
            (None, false, false, "libimre_runtime.a"),
            (None, true, true, "libimre_runtime.a"),
        ] {
            assert_eq!(
                runtime_archive(None, allocator, linux, sanitize).unwrap(),
                std::env::current_exe().unwrap().with_file_name(filename)
            );
        }
    }
}

/// Without a bundled lld, the C compiler's default linker (GNU ld.bfd on Debian) dominates native build
/// time. Prefer a fast ELF linker found on PATH: wild, then mold, then ld.lld. `IMRE_LINKER=PATH`
/// selects one explicitly; `IMRE_LINKER=system` keeps the compiler's default.
fn fast_linker() -> Option<std::path::PathBuf> {
    match std::env::var_os("IMRE_LINKER") {
        Some(value) if value == "system" => return None,
        Some(value) if !value.is_empty() => return Some(value.into()),
        _ => {}
    }
    let path = std::env::var_os("PATH")?;
    ["wild", "mold", "ld.lld"].iter().find_map(|name| {
        std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    })
}
