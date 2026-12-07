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

const CONFIG: &str = r#"{
  "runtimeOptions": {
    "tfm": "net11.0",
    "framework": { "name": "Microsoft.NETCore.App", "version": "11.0.0" }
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
    for (file, text) in RUNTIME {
        if features.includes_file(file) {
            fs::write(runtime_source.join(file), text).map_err(|error| error.to_string())?;
        }
    }
    fs::write(
        runtime_source.join("Features.props"),
        features.features_props_xml(),
    )
    .map_err(|error| error.to_string())?;

    let dotnet = std::env::var_os("DOTNET").unwrap_or_else(|| "dotnet".into());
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
    fs::copy(
        runtime_output.join("Imre.Managed.dll"),
        bundle.join("Imre.Managed.dll"),
    )
    .map_err(|error| error.to_string())?;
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
