//! Only recognize a direct in-process Clang driver. A wrapper can
//! silently change code generation, invoke another compiler or load
//! arbitrary plugins. Such invocations use the ordinary driver path.
use super::{Key, Store};
use std::env;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn resolve(name: &OsStr) -> io::Result<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return path.canonicalize();
    }
    let dirs = env::var_os("PATH").ok_or_else(|| io::Error::other("no compiler path"))?;
    for root in env::split_paths(&dirs) {
        let p = root.join(name);
        if p.is_file() && p.metadata()?.mode() & 0o111 != 0 {
            return p.canonicalize();
        }
    }
    Err(io::Error::other("cannot resolve compiler"))
}

fn libraries(exe: &Path) -> io::Result<Vec<PathBuf>> {
    let mut magic = [0u8; 4];
    File::open(exe)?.read_exact(&mut magic)?;
    if magic != *b"\x7fELF" {
        return Err(io::Error::other("not a direct Linux compiler binary"));
    }
    let result = Command::new("ldd").env("LC_ALL", "C").arg(exe).output()?;
    if !result.status.success() {
        return Err(io::Error::other("compiler libraries unavailable"));
    }
    let mut files = vec![exe.to_path_buf()];
    let text = std::str::from_utf8(&result.stdout).map_err(io::Error::other)?;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("linux-vdso.") || line.starts_with("linux-gate.") {
            continue;
        }
        let path = line.split_once(" => ").map_or(line, |(_, p)| p);
        let path = path
            .rsplit_once(" (0x")
            .ok_or_else(|| io::Error::other("unresolved dependency"))?
            .0;
        let file = Path::new(path);
        if !file.is_absolute() {
            return Err(io::Error::other("non-absolute library path"));
        }
        files.push(file.canonicalize()?);
    }
    if files.len() < 2 {
        return Err(io::Error::other("no dynamic library manifest"));
    }
    Ok(files)
}

/// Tools commonly ship LLVM in a large shared library. Avoid hashing
/// hundreds of megabytes per tiny program. A replacement or in-place
/// edit changes the inode or change timestamp even if mtime is restored.
fn stamp(files: &[PathBuf]) -> io::Result<String> {
    let mut stamp = Key::default();
    stamp.add(b"imre compiler files v1");
    for f in files {
        stamp.arg(f.as_os_str());
        let m = f.metadata()?;
        for field in [
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime() as u64,
            m.mtime_nsec() as u64,
            m.ctime() as u64,
            m.ctime_nsec() as u64,
        ] {
            stamp.add(&field.to_le_bytes());
        }
    }
    Ok(stamp.finish())
}

fn fingerprint(store: &Store, files: &[PathBuf]) -> io::Result<String> {
    let id = stamp(files)?;
    if let Some(digest) = store.read(&id)
        && digest.len() == 64
        && digest.iter().all(u8::is_ascii_hexdigit)
    {
        return String::from_utf8(digest).map_err(io::Error::other);
    }
    let mut h = Key::default();
    for path in files {
        h.arg(path.as_os_str());
        h.file(path)?;
    }
    if stamp(files)? != id {
        return Err(io::Error::other("toolchain changed during fingerprinting"));
    }
    let digest = h.finish();
    let _ = store.write(&id, digest.as_bytes());
    Ok(digest)
}

pub(super) fn identify(key: &mut Key, store: &Store, cc: &mut Command) -> io::Result<()> {
    for var in [
        "LD_PRELOAD",
        "LD_AUDIT",
        "CCC_OVERRIDE_OPTIONS",
        "CLANG_CONFIG_FILE_SYSTEM_DIR",
        "CLANG_CONFIG_FILE_USER_DIR",
    ] {
        if env::var_os(var).is_some_and(|v| !v.is_empty()) {
            return Err(io::Error::other("custom compiler environment"));
        }
    }
    let binary = resolve(cc.get_program())?;
    let files = libraries(&binary)?;
    let dry = cc.arg("-###").output()?;
    let desc = std::str::from_utf8(&dry.stderr).map_err(io::Error::other)?;
    let direct = desc.lines().any(|s| s.trim() == "(in-process)");
    let mut invocations = desc.lines().filter(|s| s.contains("\"-cc1\""));
    let Some((driver, _)) = invocations
        .next()
        .and_then(|s| s.trim().strip_prefix('"'))
        .and_then(|s| s.split_once('"'))
    else {
        return Err(io::Error::other("no Clang frontend"));
    };
    if !dry.status.success()
        || !direct
        || invocations.next().is_some()
        || Path::new(driver).canonicalize()? != binary
        || !desc.contains("\"-emit-obj\"")
        || [
            "Configuration file:",
            "\"-load\"",
            "\"-fplugin",
            "\"-include-pch",
            "\"-fmodule",
            "\"-fprofile",
            "\"-ivfsoverlay",
        ]
        .iter()
        .any(|s| desc.contains(s))
    {
        return Err(io::Error::other("unrecognized Clang configuration"));
    }
    key.add(fingerprint(store, &files)?.as_bytes());
    key.add(&dry.stderr);
    Ok(())
}

#[test]
fn replacing_a_compiler_file_invalidates_the_digest_even_with_the_same_mtime() {
    use std::fs;
    let root = super::Scratch::new(&env::temp_dir()).unwrap();
    let cache = Store::open(root.path(), super::LIMIT).unwrap();
    let path = root.path().join("tool");
    fs::write(&path, b"first").unwrap();
    let time = path.metadata().unwrap().modified().unwrap();
    let first = fingerprint(&cache, std::slice::from_ref(&path)).unwrap();
    let other = root.path().join("other");
    fs::write(&other, b"later").unwrap();
    File::open(&other).unwrap().set_modified(time).unwrap();
    fs::rename(other, &path).unwrap();
    assert_ne!(first, fingerprint(&cache, &[path]).unwrap());
}
