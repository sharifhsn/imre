//! Local native compilation, object reuse and staging. The interface
//! contains only the selected program and Clang inputs. Neither the
//! Python frontend nor semantic analysis is required to build this crate.
#![forbid(unsafe_code)]
mod cache;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Locations {
    Off,
    Lines,
    Frames,
}

pub struct Invocation<'a> {
    pub clang: &'a Path,
    pub c: &'a str,
    pub libraries: &'a [&'a str],
    pub unwind: bool,
    pub policy: &'a str,
    pub level: &'a str,
    pub locations: Locations,
    pub sanitize: bool,
}

/// Staging the native output beside its destination makes publication
/// atomic. Never leave a partial executable on a compiler or linker error.
pub struct Scratch(PathBuf);
impl Scratch {
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn new(parent: &Path) -> Result<Self, String> {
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

/// Every native artifact starts with the same language, target and
/// optimization switches. The cache keys the actual argument vector.
fn compiler(job: &Invocation<'_>) -> Command {
    let mut cc = Command::new(job.clang);
    // Let Clang generate target-specific invoke and landing-pad metadata
    // only when the solved program contains a live exception handler.
    if job.unwind {
        cc.args(["-std=gnu++20", "-x", "c++", "-fexceptions"]);
        // C math headers suffice. GMP includes <iosfwd> in C++ mode.
        if !job.libraries.contains(&"-lgmp") {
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
    .arg(format!("-O{}", job.level));
    if job.sanitize {
        cc.args([
            "-fsanitize=undefined,float-cast-overflow",
            "-fsanitize-trap=all",
        ]);
    }
    if job.locations != Locations::Off {
        // Debian Clang otherwise embeds the unique temporary link path
        // in DW_AT_producer. Keep the compiler version and line tables.
        cc.args(["-gline-tables-only", "-gno-record-command-line"]);
    }
    if job.locations == Locations::Frames {
        cc.arg("-fno-omit-frame-pointer");
    }
    cc
}

fn clang(job: &Invocation<'_>, output: &Path, llvm: bool) -> Result<(), String> {
    let mut cc = compiler(job);
    if llvm {
        cc.args(["-S", "-emit-llvm"]);
    } else {
        // The stdin translation unit set -x c (or c++). Restore suffix
        // detection for support archives, leaving option-only links alone.
        if job.libraries.iter().any(|s| !s.starts_with('-')) {
            cc.args(["-x", "none"]);
        }
        cc.arg("-Wl,--gc-sections").args(job.libraries);
    }
    cc.arg("-o").arg(output);
    feed(&mut cc, job).map_err(|e| format!("{}: {e}", job.clang.display()))
}

fn feed(cc: &mut Command, job: &Invocation<'_>) -> std::io::Result<()> {
    let mut child = cc.stdin(Stdio::piped()).spawn()?;
    let written = child.stdin.take().unwrap().write_all(job.c.as_bytes());
    let status = child.wait()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "native compiler exited with {status}"
        )));
    }
    written
}

fn timing(label: &str, t: Instant) {
    if env::var_os("IMRE_TIMINGS").is_some() {
        eprintln!("{label}_us={}", t.elapsed().as_micros());
    }
}

impl Invocation<'_> {
    pub fn llvm(&self, dest: &Path) -> Result<(), String> {
        clang(self, dest, true)
    }
    pub fn executable(&self, stage: &Scratch, cache: Option<&Path>) -> Result<PathBuf, String> {
        let binary = stage.0.join("app");
        let start = Instant::now();
        let cached = cache.is_some_and(|dir| match cache::link(self, dir, &stage.0, &binary) {
            Ok(hit) => {
                if env::var_os("IMRE_TIMINGS").is_some() {
                    eprintln!("native_cache={}", if hit { "hit" } else { "miss" });
                }
                true
            }
            Err(e) => {
                if env::var_os("IMRE_TIMINGS").is_some() {
                    eprintln!("native_cache=bypass ({e})");
                }
                false
            }
        });
        if !cached {
            clang(self, &binary, false)?;
        }
        timing("native", start);
        Ok(binary)
    }
}
