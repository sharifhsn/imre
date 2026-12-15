//! Patch the pinned ASCII cargo-dist manifests using each project's sidecar rules.
use serde_json::Value;
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs, io};

fn checksum(path: &Path, strict: bool) -> Result<String, String> {
    let file = path.display();
    let text = fs::read_to_string(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => {
            format!("FileNotFoundError: [Errno 2] No such file or directory: '{file}'")
        }
        _ => err.to_string(),
    })?;
    let line = text.trim();
    if strict && (line.is_empty() || line.contains(['\n', '\r'])) {
        return Err(format!("ValueError: expected one checksum in {file}"));
    }
    let Some(hash) = line.split_whitespace().next() else {
        return Err(format!("ValueError: empty checksum file: {file}"));
    };
    if strict {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "ValueError: invalid SHA-256 checksum in {file}: '{hash}'"
            ));
        }
        Ok(hash.to_ascii_lowercase())
    } else if hash.chars().count() != 64 {
        Err(format!(
            "ValueError: unexpected sha256 length in {file}: '{hash}'"
        ))
    } else {
        Ok(hash.to_owned())
    }
}

fn patch(path: &str, dir: &Path, ruff: bool) -> Result<(), String> {
    let mut manifest: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let artifacts = manifest["artifacts"].as_object_mut().unwrap();
    let mut patched = 0;
    let mut skipped = 0;
    if ruff {
        for (name, artifact) in artifacts {
            if artifact["kind"] != "executable-zip" || !dir.join(name).is_file() {
                continue;
            }
            let sidecar = dir.join(format!("{name}.sha256"));
            artifact["checksums"]["sha256"] = checksum(&sidecar, true)?.into();
            patched += 1;
        }
        if patched == 0 {
            return Err(format!(
                "ValueError: no executable archives found in {}",
                dir.display()
            ));
        }
    } else {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".sha256"))
            .collect();
        names.sort_unstable();
        for name in names {
            let key = name.strip_suffix(".sha256").unwrap();
            let Some(artifact) = artifacts.get_mut(key).filter(|v| !v.is_null()) else {
                let manifest = Path::new(path).file_name().unwrap().display();
                eprintln!(
                    "warning: checksum file {name} does not match any artifact in {manifest}"
                );
                skipped += 1;
                continue;
            };
            artifact["checksums"]["sha256"] = checksum(&dir.join(name), false)?.into();
            patched += 1;
        }
        if patched == 0 {
            return Err(format!(
                "error: no artifact checksums were patched from {}",
                dir.display()
            ));
        }
    }
    let mut output = serde_json::to_vec_pretty(&manifest).unwrap();
    output.push(b'\n');
    fs::write(path, output).unwrap();
    if ruff {
        println!("patched {patched} archive checksum(s) in {path}");
    } else {
        let note = if skipped == 0 {
            String::new()
        } else {
            format!(" ({skipped} checksum file(s) skipped)")
        };
        eprintln!("patched {patched} artifact checksum(s) in {path}{note}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().collect();
    assert!(args.len() == 5 && args[1] == "--manifest" && args[3] == "--artifacts-dir");
    let project = env::var("CHECKSUM_PROJECT").unwrap();
    assert!(matches!(project.as_str(), "uv" | "ruff"));
    if let Err(message) = patch(&args[2], Path::new(&args[4]), project == "ruff") {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
