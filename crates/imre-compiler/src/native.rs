use crate::{HELP, compile};
use imre_ir::Policy;
use imre_native::{Invocation, Locations, Scratch};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

struct Options {
    policy: Policy,
    output: Option<PathBuf>,
    clang: PathBuf,
    cache: Option<PathBuf>,
    c: Option<PathBuf>,
    llvm: Option<PathBuf>,
    level: String,
    sanitize: bool,
    locations: Locations,
    quiet: bool,
    roots: Vec<String>,
    stdlib: Option<String>,
    argv: Vec<String>,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut disabled = false;
    let mut opts = Options {
        cache: env::var_os("IMRE_CACHE_DIR")
            .filter(|s| !s.is_empty())
            .map(Into::into),
        policy: Policy::default(),
        output: None,
        clang: env::var_os("IMRE_CLANG")
            .or_else(|| env::var_os("CLANG"))
            .unwrap_or_else(|| "clang".into())
            .into(),
        c: None,
        llvm: None,
        level: "3".into(),
        sanitize: false,
        locations: Locations::Off,
        quiet: false,
        roots: vec![],
        stdlib: None,
        argv: vec![],
    };
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("expected a value for {arg}"))
        };
        match arg.as_str() {
            "--" => {
                opts.argv.extend(args);
                break;
            }
            "-I" => opts.roots.push(value()?),
            "--stdlib" => opts.stdlib = Some(value()?),
            "-C" => opts.policy = value()?.parse()?,
            "-o" => opts.output = Some(value()?.into()),
            "--clang" => opts.clang = value()?.into(),
            "--emit-c" => opts.c = Some(value()?.into()),
            "--emit-llvm" => opts.llvm = Some(value()?.into()),
            "--opt-level" => opts.level = value()?,
            "--plain-native" => opts.level = "0".into(),
            "--profile" => opts.locations = Locations::Frames,
            "--line-tables" => {
                if opts.locations == Locations::Off {
                    opts.locations = Locations::Lines;
                }
            }
            "--ubsan" => opts.sanitize = true,
            "--quiet" => opts.quiet = true,
            "--reachable-only" => (),
            "--cache-dir" => opts.cache = Some(value()?.into()),
            "--no-cache" => disabled = true,
            _ => return Err(format!("unknown option {arg}\n{HELP}")),
        }
    }
    if !matches!(opts.level.as_str(), "0" | "1" | "2" | "3" | "s" | "z") {
        return Err(format!("invalid optimization level {}", opts.level));
    }
    if disabled {
        opts.cache = None;
    }
    Ok(opts)
}

fn destination(path: &Path) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(parent.join(path.file_name().ok_or("expected file path")?))
}

fn save(from: &Path, to: &Path) -> Result<(), String> {
    fs::rename(from, to).map_err(|e| format!("{}: {e}", to.display()))
}

fn timing(label: &str, t: Instant) {
    if env::var_os("IMRE_TIMINGS").is_some() {
        eprintln!("{label}_us={}", t.elapsed().as_micros());
    }
}

pub(super) fn drive(command: &str, mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let source = args.next().ok_or(HELP)?;
    let opts = options(args)?;
    if command != "run" && !opts.argv.is_empty() {
        return Err("program arguments require run".into());
    }
    if command != "build" && opts.output.is_some() {
        return Err("-o requires build".into());
    }
    let target = if command == "build" {
        let default = Path::new(&source).file_stem().ok_or("missing file name")?;
        Some(destination(
            opts.output.as_deref().unwrap_or_else(|| Path::new(default)),
        )?)
    } else {
        None
    };
    let mut paths = vec![destination(Path::new(&source))?];
    for path in [&target, &opts.c, &opts.llvm].into_iter().flatten() {
        let dest = destination(path)?;
        if paths.contains(&dest) {
            return Err(format!("duplicate input or output {}", dest.display()));
        }
        paths.push(dest);
    }
    let (program, analysis) = compile(
        &source,
        opts.roots.clone(),
        opts.stdlib.as_deref(),
        opts.policy,
        opts.level != "0",
    )?;
    if let Some(issue) = analysis.issues.first() {
        return Err(program.display(issue));
    }
    let start = Instant::now();
    let plan = imre_layout::lower(&program, &analysis).map_err(|e| program.display(&e))?;
    timing("layout", start);
    let start = Instant::now();
    let stages = env::var_os("IMRE_STAGES");
    let mut tr = if stages.is_some() && opts.locations != Locations::Off {
        imre_codegen::generate_mapped(&plan)
    } else {
        imre_codegen::generate(&plan)
    }
    .map_err(|e| program.display(&e))?;
    timing("codegen", start);
    if let Some(path) = stages {
        let dir = Path::new(&path);
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        if let Some(map) = tr.source_map.take() {
            // Replace the identity of the generated translation unit, not
            // individual line locations. A stale map must never silently
            // attach an unrelated source to a hot address.
            use std::fmt::Write as _;
            let mut id = String::with_capacity(64);
            for byte in Sha256::digest(map.as_bytes()) {
                write!(id, "{byte:02x}").unwrap();
            }
            tr.c.insert_str(0, &format!("#line 2 \"imre-{id}.c\" "));
            fs::write(dir.join("sources.tsv"), map).map_err(|e| e.to_string())?;
        }
        fs::write(dir.join("functions.tsv"), imre_codegen::function_map(&plan))
            .map_err(|e| e.to_string())?;
    }
    if let Some(path) = &opts.c {
        let path = destination(path)?;
        let stage = Scratch::new(path.parent().unwrap())?;
        let tmp = stage.path().join("code.c");
        fs::write(&tmp, &tr.c).map_err(|e| e.to_string())?;
        save(&tmp, &path)?;
    }
    // Resolve only requested Imre support archives. The object cache
    // relinks on each invocation, so it cannot hide a changed archive.
    let mut libraries = tr.libraries;
    let archive;
    if command != "check"
        && let Some(i) = libraries.iter().position(|&s| s == "-l:libimre_syntax.a")
    {
        let base = if let Some(dir) = env::var_os("IMRE_NATIVE_DIR") {
            PathBuf::from(dir)
        } else {
            env::current_exe()
                .map_err(|e| e.to_string())?
                .parent()
                .ok_or("missing compiler directory")?
                .to_owned()
        };
        archive = base.join("libimre_syntax.a").canonicalize().map_err(|e| {
            format!(
                "missing syntax archive in {} ({e}). Build imre-syntax or set IMRE_NATIVE_DIR",
                base.display()
            )
        })?;
        libraries[i] = archive.to_str().ok_or("non-UTF-8 archive path")?;
    }
    let native = Invocation {
        clang: &opts.clang,
        c: &tr.c,
        libraries: &libraries,
        unwind: tr.unwind,
        policy: opts.policy.fingerprint(),
        level: &opts.level,
        locations: opts.locations,
        sanitize: opts.sanitize,
    };
    if let Some(path) = &opts.llvm {
        let path = destination(path)?;
        let stage = Scratch::new(path.parent().unwrap())?;
        let tmp = stage.path().join("code.ll");
        native.llvm(&tmp)?;
        save(&tmp, &path)?;
    }
    if command == "check" {
        return Ok(());
    }
    let parent = target
        .as_deref()
        .and_then(Path::parent)
        .map_or_else(env::temp_dir, Path::to_path_buf);
    let stage = Scratch::new(&parent)?;
    let binary = native.executable(&stage, opts.cache.as_deref())?;
    if let Some(target) = target {
        save(&binary, &target)?;
        if !opts.quiet {
            eprintln!("Built {}", target.display());
        }
    } else {
        use std::os::unix::process::CommandExt;
        let status = Command::new(&binary)
            .arg0(&source)
            .args(opts.argv)
            .status()
            .map_err(|e| e.to_string())?;
        drop(stage);
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1))
        }
    }
    Ok(())
}
