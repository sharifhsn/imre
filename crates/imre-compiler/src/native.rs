use crate::{HELP, compile};
use imre_codegen::Translation;
use imre_ir::Policy;
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Locations {
    Off,
    Lines,
    Frames,
}
struct Options {
    policy: Policy,
    output: Option<PathBuf>,
    clang: PathBuf,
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
    let mut opts = Options {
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
            "--reachable-only" | "--no-cache" => (),
            _ => return Err(format!("unknown option {arg}\n{HELP}")),
        }
    }
    if !matches!(opts.level.as_str(), "0" | "1" | "2" | "3" | "s" | "z") {
        return Err(format!("invalid optimization level {}", opts.level));
    }
    Ok(opts)
}

/// Staging the native output beside its destination makes publication
/// atomic. Never leave a partial executable on a compiler or linker error.
struct Scratch(PathBuf);
impl Scratch {
    fn new(parent: &Path) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        for i in 0..128 {
            let dir = parent.join(format!(".imre-{}-{i}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
        }
        Err("could not reserve native staging directory".into())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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

fn clang(tr: &Translation, opts: &Options, output: &Path, llvm: bool) -> Result<(), String> {
    let mut cc = Command::new(&opts.clang);
    // Let Clang generate target-specific invoke and landing-pad metadata
    // only when the solved program contains a live exception handler.
    if tr.unwind {
        cc.args(["-std=gnu++20", "-x", "c++", "-fexceptions"]);
        // C math headers suffice. GMP includes <iosfwd> in C++ mode.
        if !tr.libraries.contains(&"-lgmp") {
            cc.arg("-nostdinc++");
        }
    } else {
        cc.args(["-std=gnu11", "-x", "c"]);
    }
    cc.args([
        "-",
        "-ffp-contract=off",
        "-fno-fast-math",
        // Domain and overflow errors are explicit in the emitted ABI.
        // Python never observes the C math errno here. Leave the libm
        // power and log algorithms intact, including constant exponents.
        "-fno-math-errno",
        "-fno-builtin-pow",
        "-fno-builtin-log",
        "-ffunction-sections",
        "-fdata-sections",
    ])
    .arg(format!("-O{}", opts.level));
    if opts.sanitize {
        cc.args([
            "-fsanitize=undefined,float-cast-overflow",
            "-fsanitize-trap=all",
        ]);
    }
    if opts.locations != Locations::Off {
        cc.arg("-gline-tables-only");
    }
    if opts.locations == Locations::Frames {
        cc.arg("-fno-omit-frame-pointer");
    }
    if llvm {
        cc.args(["-S", "-emit-llvm"]);
    } else {
        cc.arg("-Wl,--gc-sections").args(&tr.libraries);
    }
    let mut child = cc
        .arg("-o")
        .arg(output)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", opts.clang.display()))?;
    let written = child.stdin.take().unwrap().write_all(tr.c.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("native compiler exited with {status}"));
    }
    written.map_err(|e| e.to_string())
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
    let mut program = compile(&source, opts.roots.clone(), opts.stdlib.as_deref())?;
    let start = Instant::now();
    let analysis = crate::solve(&mut program, opts.policy, opts.level != "0")?;
    timing("analysis", start);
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
        let tmp = stage.0.join("code.c");
        fs::write(&tmp, &tr.c).map_err(|e| e.to_string())?;
        save(&tmp, &path)?;
    }
    if let Some(path) = &opts.llvm {
        let path = destination(path)?;
        let stage = Scratch::new(path.parent().unwrap())?;
        let tmp = stage.0.join("code.ll");
        clang(&tr, &opts, &tmp, true)?;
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
    let binary = stage.0.join("app");
    let start = Instant::now();
    clang(&tr, &opts, &binary, false)?;
    timing("native", start);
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
