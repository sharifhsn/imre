use imre_compiler::CompileOptions;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

const RUNTIME: &[(&str, &str)] = &[
    (
        "Imre.Managed.csproj",
        include_str!("../dotnet-runtime/Imre.Managed.csproj"),
    ),
    ("BytesOps.cs", include_str!("../dotnet-runtime/BytesOps.cs")),
    ("Files.cs", include_str!("../dotnet-runtime/Files.cs")),
    ("Instance.cs", include_str!("../dotnet-runtime/Instance.cs")),
    ("Mappings.cs", include_str!("../dotnet-runtime/Mappings.cs")),
    (
        "PyByteArray.cs",
        include_str!("../dotnet-runtime/PyByteArray.cs"),
    ),
    ("PyDict.cs", include_str!("../dotnet-runtime/PyDict.cs")),
    ("PyInt.cs", include_str!("../dotnet-runtime/PyInt.cs")),
    (
        "PyIntList.cs",
        include_str!("../dotnet-runtime/PyIntList.cs"),
    ),
    (
        "PyIntListSlice.cs",
        include_str!("../dotnet-runtime/PyIntListSlice.cs"),
    ),
    (
        "PyKeyComparer.cs",
        include_str!("../dotnet-runtime/PyKeyComparer.cs"),
    ),
    ("PySet.cs", include_str!("../dotnet-runtime/PySet.cs")),
    ("Runtime.cs", include_str!("../dotnet-runtime/Runtime.cs")),
    (
        "Sequences.cs",
        include_str!("../dotnet-runtime/Sequences.cs"),
    ),
    (
        "StrIntMap.cs",
        include_str!("../dotnet-runtime/StrIntMap.cs"),
    ),
];

// EventSource support off: the runtime otherwise creates NativeRuntimeEventSource during
// startup (~1.2 ms per process). Native EventPipe/LTTng tracing is unaffected.
// TieredPGO off: Imre programs are short, so the instrumented Tier-0 pass and its profile bookkeeping cost
// more than PGO-guided Tier-1 code returns. See research/dotnet-tieredpgo-off/RESULTS.md.
const CONFIG: &str = r#"{
  "runtimeOptions": {
    "tfm": "net11.0",
    "framework": { "name": "Microsoft.NETCore.App", "version": "11.0.0" },
    "configProperties": {
      "System.Diagnostics.Tracing.EventSource.IsSupported": false,
      "System.Runtime.TieredPGO": false
    }
  }
}
"#;

pub(crate) fn package(
    entry: &Path,
    root: Option<&Path>,
    output: &Path,
    options: &CompileOptions,
    native_aot: bool,
) -> Result<(), String> {
    let name = output
        .file_name()
        .and_then(|part| part.to_str())
        .filter(|name| {
            !name.eq_ignore_ascii_case("Imre.Managed")
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        })
        .ok_or("use a simple .NET output directory name such as telemetry")?;
    if output.exists() {
        return Err(format!(
            "output directory already exists: {}",
            output.display()
        ));
    }
    let (image, features) =
        imre_compiler::managed_graph::compile_application_with_runtime(entry, root, name, options)
            .map_err(|error| format!("{}: {error}", entry.display()))?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::tempdir_in(parent).map_err(|error| error.to_string())?;
    let runtime_source = stage.path().join("runtime");
    let runtime_output = stage.path().join("runtime-build");
    let bundle = stage.path().join("bundle");
    for dir in [&runtime_source, &bundle] {
        fs::create_dir(dir).map_err(|error| error.to_string())?;
    }
    let dotnet = std::env::var_os("DOTNET").unwrap_or_else(|| "dotnet".into());
    let props = features.features_props_xml();
    let cached = runtime_cache_path(&dotnet, features, &props);
    if let Some(dll) = cached.as_deref().filter(|dll| dll.is_file()) {
        fs::copy(dll, bundle.join("Imre.Managed.dll")).map_err(|error| error.to_string())?;
    } else {
        for (file, text) in RUNTIME {
            if features.includes_file(file) {
                fs::write(runtime_source.join(file), text).map_err(|error| error.to_string())?;
            }
        }
        fs::write(runtime_source.join("Features.props"), &props)
            .map_err(|error| error.to_string())?;
        let build = Command::new(&dotnet)
            .args([
                "build",
                "--configuration",
                "Release",
                "--disable-build-servers",
            ])
            .arg(runtime_source.join("Imre.Managed.csproj"))
            .arg("--output")
            .arg(&runtime_output)
            .output()
            .map_err(|error| format!("could not start the .NET 11 SDK: {error}"))?;
        if !build.status.success() {
            return Err(format!(
                ".NET runtime build failed ({}):\n{}{}",
                build.status,
                String::from_utf8_lossy(&build.stdout),
                String::from_utf8_lossy(&build.stderr)
            ));
        }
        let built = runtime_output.join("Imre.Managed.dll");
        fs::copy(&built, bundle.join("Imre.Managed.dll")).map_err(|error| error.to_string())?;
        if let Some(dll) = cached.as_deref() {
            // Best effort: a failed cache write only costs the next build a runtime compile.
            let _ = publish_cached_runtime(&built, dll);
        }
    }
    fs::write(bundle.join(format!("{name}.dll")), image).map_err(|error| error.to_string())?;
    fs::write(bundle.join(format!("{name}.runtimeconfig.json")), CONFIG)
        .map_err(|error| error.to_string())?;
    if native_aot {
        publish_native(&dotnet, stage.path(), &bundle, name)?;
    }
    fs::rename(bundle, output)
        .map_err(|error| format!("could not publish {}: {error}", output.display()))?;
    Ok(())
}

fn publish_native(dotnet: &OsStr, stage: &Path, bundle: &Path, name: &str) -> Result<(), String> {
    let source = stage.join("aot");
    let output = stage.join("aot-build");
    fs::create_dir(&source).map_err(|error| error.to_string())?;
    let project = source.join("Imre.Aot.csproj");
    fs::write(&project, include_str!("../dotnet-runtime/Imre.Aot.csproj"))
        .map_err(|error| error.to_string())?;
    fs::write(
        source.join("Program.cs"),
        r#"throw new System.InvalidOperationException("missing verified Imre assembly");"#,
    )
    .map_err(|error| error.to_string())?;

    let build = Command::new(dotnet)
        .arg("publish")
        .arg(project)
        .args([
            "--configuration",
            "Release",
            "--use-current-runtime",
            "--disable-build-servers",
            "-m:1",
        ])
        .arg(format!("-p:AssemblyName={name}"))
        .arg("--output")
        .arg(&output)
        .output()
        .map_err(|error| format!("could not start .NET NativeAOT publish: {error}"))?;
    if !build.status.success() {
        return Err(format!(
            ".NET NativeAOT publish failed ({}):\n{}{}",
            build.status,
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        ));
    }
    let executable = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    fs::copy(output.join(&executable), bundle.join(&executable))
        .map_err(|error| format!("could not package {executable}: {error}"))?;
    Ok(())
}

/// Location of the compiled `Imre.Managed.dll` for this runtime source, feature set and SDK.
///
/// The runtime is part of the toolchain, like the native backend's runtime archive: compiling it
/// once per feature set keeps MSBuild and Roslyn off the per-program path.
fn runtime_cache_path(
    dotnet: &OsStr,
    features: imre_compiler::managed_graph::ManagedRuntimeFeatures,
    props: &str,
) -> Option<std::path::PathBuf> {
    if std::env::var_os("IMRE_NO_DOTNET_RUNTIME_CACHE").is_some() {
        return None;
    }
    let base = std::env::var_os("IMRE_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(|v| Path::new(&v).join("imre")))
        .or_else(|| std::env::var_os("HOME").map(|v| Path::new(&v).join(".cache/imre")))?;
    if !base.is_absolute() {
        return None;
    }
    let mut key = blake3::Hasher::new();
    key.update(b"imre-dotnet-runtime-v1\0");
    // Identify the SDK by the resolved host binary and its modification stamp.
    let host = which_dotnet(dotnet)?;
    let meta = fs::metadata(&host).ok()?;
    key.update(host.as_os_str().as_encoded_bytes());
    key.update(&meta.len().to_le_bytes());
    if let Ok(modified) = meta.modified()
        && let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        key.update(&since.as_nanos().to_le_bytes());
    }
    key.update(props.as_bytes());
    for (file, text) in RUNTIME {
        if features.includes_file(file) {
            key.update(file.as_bytes());
            key.update(b"\0");
            key.update(&(text.len() as u64).to_le_bytes());
            key.update(text.as_bytes());
        }
    }
    let hex = key.finalize().to_hex();
    Some(
        base.join("v1")
            .join("dotnet-runtime")
            .join(hex.as_str())
            .join("Imre.Managed.dll"),
    )
}

fn which_dotnet(dotnet: &OsStr) -> Option<std::path::PathBuf> {
    let path = Path::new(dotnet);
    if path.components().count() > 1 {
        return path.canonicalize().ok();
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(path))
            .find(|candidate| candidate.is_file())
            .and_then(|found| found.canonicalize().ok())
    })
}

fn publish_cached_runtime(built: &Path, dll: &Path) -> std::io::Result<()> {
    let dir = dll.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let parent = dir.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    fs::copy(built, stage.path().join("Imre.Managed.dll"))?;
    // Another build may have published the same key first; either copy is equivalent.
    match fs::rename(stage.keep(), dir) {
        Ok(()) => Ok(()),
        Err(_) if dll.is_file() => Ok(()),
        Err(error) => Err(error),
    }
}
