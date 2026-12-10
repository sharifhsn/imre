use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use imre_compiler::CompileOptions;

use super::build_output::Verbosity;
use super::{Allocator, USAGE};

const DEFAULT_NATIVE_OPT_LEVEL: &str = match option_env!("IMRE_DEFAULT_NATIVE_OPT_LEVEL") {
    None => "3",
    Some(level) if matches!(level.as_bytes(), [b'0'..=b'3']) => level,
    Some(_) => panic!("IMRE_DEFAULT_NATIVE_OPT_LEVEL expects 0, 1, 2, or 3"),
};

fn site_path_files(directory: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| !name.starts_with('.') && name.ends_with(".pth"))
        })
        .map(|entry| entry.path())
}

fn declarative_site_path(line: &str) -> Option<&str> {
    if line.starts_with('#') || line.starts_with("import ") || line.starts_with("import\t") {
        return None;
    }
    let path = line.trim_end_matches(imre_ast::strings::python_whitespace);
    (!path.is_empty()).then_some(path)
}

/// Collect possible compiler inputs. Only site.addpackage knows which lines will run.
fn venv_path_inputs(directory: PathBuf) -> Option<(PathBuf, Vec<PathBuf>)> {
    let mut files: Vec<_> = site_path_files(&directory).collect();
    if files.is_empty() {
        return None;
    }
    files.sort_unstable();
    let mut roots = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        for line in text.split(|c: char| imre_ast::strings::is_line_boundary(u32::from(c))) {
            let Some(path) = declarative_site_path(line) else {
                continue;
            };
            let root = ruff_db::system::SystemPath::absolute(path, directory.to_str()?)
                .as_std_path()
                .to_owned();
            if root.exists() && !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    Some((directory, roots))
}

/// Resolve declarative site paths without running Python startup code.
fn static_site_paths(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let directory = std::path::absolute(directory).map_err(|e| e.to_string())?;
    let entries = std::fs::read_dir(&directory).map_err(|e| {
        format!(
            "cannot read site-packages directory {}: {e}",
            directory.display()
        )
    })?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| !name.starts_with('.') && name.ends_with(".pth"))
        {
            files.push(entry.path());
        }
    }
    files.sort_unstable();
    let mut paths = vec![directory.clone()];
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| format!("cannot read site path file {}: {e}", file.display()))?;
        let text = text
            .strip_prefix('\u{feff}')
            .unwrap_or(&text)
            .replace("\r\n", "\n");
        for (index, line) in text
            .split(|c: char| imre_ast::strings::is_line_boundary(u32::from(c)))
            .enumerate()
        {
            if line.starts_with("import ") || line.starts_with("import\t") {
                return Err(format!(
                    "{}:{}: executable .pth code is outside the finite AOT import graph\n  help: replace the startup hook with declarative path entries, or pass each package root with --extension-path DIRECTORY",
                    file.display(),
                    index + 1
                ));
            }
            let Some(line) = declarative_site_path(line) else {
                continue;
            };
            let directory_text = directory
                .to_str()
                .ok_or("site-packages paths must be valid UTF-8")?;
            let path = ruff_db::system::SystemPath::absolute(line, directory_text)
                .as_std_path()
                .to_owned();
            if path.exists() && !paths.contains(&path) {
                if !path.is_dir() {
                    return Err(format!(
                        "{}:{}: declarative AOT site path is not a directory: {}\n  help: pass an archive separately with --extension-path PATH",
                        file.display(),
                        index + 1,
                        path.display()
                    ));
                }
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

#[derive(Default)]
pub(super) struct BuildOptions {
    pub source_path: Option<PathBuf>,
    pub help: bool,
    pub watch: bool,
    /// Report every blocker of the import closure instead of the first diagnostic.
    pub all_blockers: bool,
    /// Where `--all-blockers` writes its JSON report; `-` is standard output.
    pub blockers_json: Option<PathBuf>,
    pub no_cache: bool,
    pub whole_program: bool,
    pub verbosity: Verbosity,
    pub output: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
    pub llvm_path: Option<PathBuf>,
    pub module_root: Option<PathBuf>,
    pub lto_linker: Option<PathBuf>,
    pub target: Option<OsString>,
    pub allocator: Option<Allocator>,
    pub clang: Option<OsString>,
    pub optimization: OsString,
    pub compile: CompileOptions,
    pub link: LinkOptions,
}

#[derive(Default)]
pub(super) struct LinkOptions {
    pub keep_dead_code: bool,
    pub relro: Relro,
    /// `-C strip=none`: keep DWARF in a WebAssembly module (stripped by default).
    pub keep_debug_info: bool,
    pub args: Vec<OsString>,
    pub verbose: bool,
}

#[derive(Default)]
pub(super) enum Relro {
    #[default]
    Full,
    Partial,
    Off,
}

impl BuildOptions {
    fn initial() -> Self {
        Self {
            clang: cfg!(target_os = "macos").then(|| OsString::from("clang")),
            optimization: DEFAULT_NATIVE_OPT_LEVEL.into(),
            ..Self::default()
        }
    }

    pub fn parse(
        command: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
    ) -> Result<Self, String> {
        let mut options = Self::initial();
        if command != "check" {
            options.read(command, &mut environment_flags()?.into_iter(), false)?;
        }
        let python_flags = options.read(command, args, true)?;
        if !python_flags.is_empty() && !options.help && options.compile.module_entry.is_none() {
            return Err("Python startup flags require build -m MODULE".into());
        }
        options.add_pythonpath();
        if command == "build"
            && !options.help
            && let Some(name) = options.compile.module_entry.take()
        {
            options.compile.require_checked_module_entry = true;
            let mut python_args = python_flags
                .into_iter()
                .chain([OsString::from("-m"), OsString::from(name)]);
            let first = python_args.next().expect("module invocation");
            let (invocation, _) = crate::python_command::parse(first, &mut python_args)
                .map_err(|error| match error {
                    crate::python_command::ParseError::Usage(message) => message,
                    crate::python_command::ParseError::FatalStartup(message)
                    | crate::python_command::ParseError::FatalCore(message) => message.into(),
                    crate::python_command::ParseError::ContextWarnings(message) => format!(
                        "Fatal Python error: config_init_context_aware_warnings: {message}\nPython runtime state: preinitialized\n"
                    ),
                })?;
            return Self::with_python_entry(options, invocation);
        }
        Ok(options)
    }

    /// Code generation and linker flags stay separate from Python's environment and arguments.
    pub(super) fn for_python(
        invocation: crate::python_command::Invocation,
    ) -> Result<Self, String> {
        use crate::python_command::Invocation;
        let flags = match &invocation {
            Invocation::Command(command) => &command.flags,
            Invocation::Module { flags, .. } | Invocation::Script { flags, .. } => flags,
        };
        let mut options = Self::initial();
        if !flags.isolated {
            options.read(
                OsStr::new("run"),
                &mut environment_flags()?.into_iter(),
                false,
            )?;
        }
        if !flags.ignore_environment {
            options.add_pythonpath();
        }
        options.verbosity = Verbosity::Quiet;
        Self::with_python_entry(options, invocation)
    }

    /// Configure the same checked named/script entry for a saved image or an immediate run.
    fn with_python_entry(
        mut options: Self,
        invocation: crate::python_command::Invocation,
    ) -> Result<Self, String> {
        use crate::python_command::Invocation;
        if options.module_root.is_some() {
            return Err(
                "--module-root takes a file entry; command strings use the interpreter search path"
                    .into(),
            );
        }
        match invocation {
            Invocation::Command(command) => {
                options.source_path = Some("-c".into());
                options.compile.command = Some(command);
            }
            Invocation::Module {
                name,
                flags,
                executable,
            } => {
                options.source_path = Some("-m".into());
                options.compile.module_entry = Some(name);
                options.compile.script_startup = Some((flags, executable));
            }
            Invocation::Script {
                path,
                flags,
                executable,
            } => {
                if path.is_dir() || imre_compiler::is_zip_path(&path) {
                    options.compile.module_entry = Some("__main__".into());
                    options.compile.path_entry = true;
                }
                options.source_path = Some(path);
                options.compile.script_startup = Some((flags, executable));
            }
        }
        let (flags, executable) = options.compile.python_startup().expect("Python invocation");
        let version = imre_compiler::PYTHON_VERSION;
        let layout = imre_ast::layout::InterpreterLayout::new(
            executable.as_ref(),
            (version.major, version.minor),
        )
        .map_err(|e| e.to_string())?;
        let stdlib = layout.stdlib_dir();
        let stdlib = stdlib.is_dir().then_some(stdlib);
        let venv = layout.venv_system_site;
        let user_site = if !flags.no_site
            && imre_ast::layout::InterpreterLayout::user_site_enabled(flags.no_user_site, venv)
                == Some(true)
        {
            imre_ast::layout::InterpreterLayout::user_base()
                .map(|base| layout.user_site(&base))
                .filter(|p| p.is_dir())
                .map(|p| std::path::absolute(p).map_err(|e| e.to_string()))
                .transpose()?
        } else {
            None
        };
        let mut prefix_sites = layout.site_packages(!flags.no_site);
        let mut site_dirs = Vec::new();
        let venv_site = venv.and_then(|_| prefix_sites.next());
        site_dirs.extend(venv_site.iter().cloned());
        site_dirs.extend(user_site.clone());
        site_dirs.extend(prefix_sites);
        site_dirs.retain(|path| path.is_dir());
        // site runs before Python prepends the script directory or command cwd.
        let has_hook = |root: &PathBuf| {
            root.join("sitecustomize.py").is_file() || root.join("sitecustomize").is_dir()
        };
        let stdlib_sitecustomize = !flags.no_site && stdlib.as_ref().is_some_and(has_hook);
        let sitecustomize = !flags.no_site
            && options
                .compile
                .extension_paths
                .iter()
                .chain(&site_dirs)
                .any(has_hook);
        let venv_site_pth = venv_site
            .filter(|_| !flags.no_site)
            .and_then(venv_path_inputs);
        // Process an enabled user site between the two venv prefix visits, including
        // when the saved program finds path files that were absent at compile time.
        options.compile.user_site_pth = user_site.filter(|dir| {
            sitecustomize || venv_site_pth.is_some() || site_path_files(dir).next().is_some()
        });
        options.compile.sitecustomize =
            sitecustomize || options.compile.user_site_pth.is_some() || venv_site_pth.is_some();
        options.compile.venv_site_pth = venv_site_pth;
        options.compile.stdlib_sitecustomize = stdlib_sitecustomize;
        #[cfg(unix)]
        if layout.stdlib_archive.is_file() {
            options.compile.installed_stdlib_archive = Some(layout.stdlib_archive.clone());
        } else {
            options.compile.stdlib_fallback = Some(super::build_cache::stdlib_archive_path()?);
        }
        options.compile.stdlib_dir = stdlib;
        options.compile.site_dirs = site_dirs;
        Ok(options)
    }

    /// Append Python import roots after the explicit compiler search paths.
    fn add_pythonpath(&mut self) {
        let Some(paths) = env::var_os("PYTHONPATH").filter(|value| !value.is_empty()) else {
            return;
        };
        let start = self.compile.extension_paths.len();
        for path in env::split_paths(&paths) {
            let path = if path.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                path
            };
            if !path.is_dir() {
                if !imre_compiler::is_zip_path(&path) {
                    continue;
                }
                self.compile
                    .python_archive_indices
                    .push(self.compile.extension_paths.len());
            }
            self.compile.extension_paths.push(path);
        }
        self.compile.pythonpath = start..self.compile.extension_paths.len();
    }

    fn read(
        &mut self,
        command: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
        command_line: bool,
    ) -> Result<Vec<OsString>, String> {
        let mut python_flags = Vec::new();
        while let Some(flag) = args.next() {
            if command_line && !flag.as_encoded_bytes().starts_with(b"-") {
                if self.source_path.replace(flag.into()).is_some() {
                    return Err(USAGE.to_owned());
                }
                continue;
            }
            if command_line && (flag == "--help" || flag == "-h") {
                self.help = true;
                break;
            }
            if command_line
                && command == "build"
                && self.source_path.is_none()
                && matches!(flag.to_str(), Some("-B" | "-S" | "-BS" | "-SB"))
            {
                python_flags.push(flag);
                continue;
            }
            if command == "check" && (flag == "--watch" || flag == "-w") {
                self.watch = true;
                continue;
            }
            if command == "check" && flag == "--all-blockers" {
                self.all_blockers = true;
                continue;
            }
            if command == "check" && flag == "--blockers-json" {
                let file = args.next().ok_or("--blockers-json requires a value")?;
                self.blockers_json = Some(file.into());
                self.all_blockers = true;
                continue;
            }
            if command == "check"
                && flag != "--module-root"
                && flag != "--extension-path"
                && flag != "--site-packages"
                && flag != "--include-module"
                && flag != "--reachable-only"
                && flag != "--strict"
                && flag != "--entry-profile"
            {
                return Err(USAGE.to_owned());
            }
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{} requires a value", flag.display()))
            };
            match flag.to_str() {
                Some("--") if command_line && command == "run" => break,
                Some("-m") if command_line && command == "build" => {
                    if self.source_path.is_some() {
                        return Err(USAGE.to_owned());
                    }
                    let name = value()?
                        .into_string()
                        .map_err(|_| "-m requires a UTF-8 module name")?;
                    self.source_path = Some("-m".into());
                    self.compile.module_entry = Some(name);
                }
                Some("-q" | "--quiet") => self.verbosity = Verbosity::Quiet,
                Some("-v" | "--verbose") => self.verbosity = Verbosity::Verbose,
                Some("--no-cache") => self.no_cache = true,
                Some("--whole-program") => self.whole_program = true,
                Some("--entry-profile") => {
                    self.compile.entry_profile = Some(value()?.into());
                    self.compile.reachable_only = true;
                }
                Some("--reachable-only") => self.compile.reachable_only = true,
                Some("--strict") => self.compile.strict = true,
                Some("--module-root") => self.module_root = Some(value()?.into()),
                Some("--extension-path") => {
                    let path: PathBuf = value()?.into();
                    self.add_extension_path(path);
                }
                Some("--site-packages") => {
                    let directory: PathBuf = value()?.into();
                    for path in static_site_paths(&directory)? {
                        self.compile.application_roots.push(path.clone());
                        self.add_extension_path(path);
                    }
                }
                Some("--include-module") => {
                    let name = value()?
                        .into_string()
                        .map_err(|_| "--include-module requires a UTF-8 module name")?;
                    self.compile.include_modules.insert(name);
                }
                Some("-o") if command == "build" => self.output = Some(value()?.into()),
                Some("--runtime") => self.runtime = Some(value()?.into()),
                Some("--emit-llvm") => self.llvm_path = Some(value()?.into()),
                Some("--clang") => {
                    let driver = value()?;
                    self.clang = if driver.is_empty() {
                        Self::initial().clang
                    } else {
                        Some(driver)
                    };
                }
                Some("--lto-linker") => self.lto_linker = Some(value()?.into()),
                Some("--target") => self.target = Some(value()?),
                Some("--allocator") => {
                    self.allocator = Some(match value()?.to_str() {
                        Some("system") => Allocator::System,
                        Some("jemalloc") => Allocator::Jemalloc,
                        _ => return Err("--allocator expects system or jemalloc".to_owned()),
                    });
                }
                Some("--opt-level") => {
                    self.optimization = value()?;
                    if !matches!(self.optimization.to_str(), Some("0" | "1" | "2" | "3")) {
                        return Err("--opt-level expects 0, 1, 2, or 3".to_owned());
                    }
                }
                Some("--sanitize") => self.compile.address_sanitizer = true,
                Some("--gc-sections") => self.link.keep_dead_code = false,
                Some("--no-gc-sections") => self.link.keep_dead_code = true,
                Some("--verbose-link") => self.link.verbose = true,
                Some("-C") => {
                    let value = value()?;
                    self.link
                        .codegen(value.to_str().ok_or("-C expects a UTF-8 option")?)?;
                }
                Some(arg) if arg.starts_with("-C") => self.link.codegen(&arg[2..])?,
                _ => return Err(format!("Unknown option: {}\n{USAGE}", flag.display())),
            }
        }
        Ok(python_flags)
    }

    fn add_extension_path(&mut self, path: PathBuf) {
        if imre_compiler::is_zip_path(&path) {
            self.compile
                .python_archive_indices
                .push(self.compile.extension_paths.len());
        }
        self.compile.extension_paths.push(path);
    }
}

impl LinkOptions {
    fn codegen(&mut self, option: &str) -> Result<(), String> {
        match option.split_once('=') {
            Some(("link-arg", arg)) => self.args.push(arg.into()),
            Some(("relro-level", level)) => {
                self.relro = match level {
                    "full" => Relro::Full,
                    "partial" => Relro::Partial,
                    "off" => Relro::Off,
                    _ => return Err("-C relro-level expects full, partial, or off".to_owned()),
                };
            }
            Some(("strip", level)) => {
                self.keep_debug_info = match level {
                    "debuginfo" => false,
                    "none" => true,
                    _ => return Err("-C strip expects debuginfo or none".to_owned()),
                };
            }
            _ => return Err(format!("Unknown codegen option: -C {option}")),
        }
        Ok(())
    }
}

fn environment_flags() -> Result<Vec<OsString>, String> {
    for name in ["IMRE_ENCODED_FLAGS", "IMREFLAGS"] {
        if let Some(value) = env::var_os(name) {
            let text = value
                .to_str()
                .ok_or_else(|| format!("{name} must be UTF-8"))?;
            return Ok(if text.is_empty() {
                Vec::new()
            } else if name == "IMRE_ENCODED_FLAGS" {
                text.split('\x1f').map(OsString::from).collect()
            } else {
                text.split_whitespace().map(OsString::from).collect()
            });
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_is_a_check_option() {
        for command in ["check", "build", "run"] {
            for flag in ["--watch", "-w"] {
                let mut options = BuildOptions::default();
                let mut args = ["main.py", flag].map(OsString::from).into_iter();
                let result = options.read(OsStr::new(command), &mut args, true);
                assert_eq!(result.is_ok(), command == "check");
                assert_eq!(options.watch, command == "check");
            }
        }
    }

    #[test]
    fn all_blockers_is_a_check_option_and_its_report_file_implies_it() {
        for command in ["check", "build"] {
            let mut options = BuildOptions::default();
            let mut args = ["main.py", "--all-blockers"]
                .map(OsString::from)
                .into_iter();
            let result = options.read(OsStr::new(command), &mut args, true);
            assert_eq!(result.is_ok(), command == "check");
            assert_eq!(options.all_blockers, command == "check");
        }
        let mut options = BuildOptions::default();
        let mut args = ["main.py", "--blockers-json", "report.json"]
            .map(OsString::from)
            .into_iter();
        options.read(OsStr::new("check"), &mut args, true).unwrap();
        assert!(options.all_blockers);
        assert_eq!(options.blockers_json, Some(PathBuf::from("report.json")));
        let mut args = ["main.py", "--blockers-json"]
            .map(OsString::from)
            .into_iter();
        let mut options = BuildOptions::default();
        assert!(options.read(OsStr::new("check"), &mut args, true).is_err());
    }

    #[test]
    fn source_is_positional_only_on_the_command_line() {
        let mut options = BuildOptions::default();
        let command = OsStr::new("build");
        let args = || ["-q", "main.py", "-v"].map(OsString::from).into_iter();
        let error = options.read(command, &mut args(), false).unwrap_err();
        assert!(error.contains("Unknown option: main.py"));
        assert!(options.source_path.is_none());
        options.read(command, &mut args(), true).unwrap();
        assert_eq!(options.source_path, Some(PathBuf::from("main.py")));
        assert!(options.verbosity == Verbosity::Verbose);
    }

    #[test]
    fn build_module_is_exclusive_and_keeps_build_options() {
        let command = OsStr::new("build");
        let mut options = BuildOptions::default();
        let mut args = ["-m", "pkg.entry", "-o", "image", "--opt-level", "3"]
            .map(OsString::from)
            .into_iter();
        options.read(command, &mut args, true).unwrap();
        assert_eq!(options.source_path.as_deref(), Some(Path::new("-m")));
        assert_eq!(options.compile.module_entry.as_deref(), Some("pkg.entry"));
        assert_eq!(options.output.as_deref(), Some(Path::new("image")));
        assert_eq!(options.optimization, OsString::from("3"));

        for words in [
            &["script.py", "-m", "pkg"][..],
            &["-m", "pkg", "script.py"][..],
            &["-m", "pkg", "-m", "other"][..],
            &["-m", "pkg", "--", "arg"][..],
            &["-m"][..],
        ] {
            let mut options = BuildOptions::default();
            let mut args = words.iter().copied().map(OsString::from);
            assert!(options.read(command, &mut args, true).is_err());
        }
    }

    #[test]
    fn site_packages_resolves_sorted_declarative_paths_and_rejects_code() {
        let temp = tempfile::tempdir().unwrap();
        let site = temp.path().join("site");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        for dir in [&site, &first, &second] {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::write(site.join("b.pth"), "../second\n../first\nmissing\n").unwrap();
        std::fs::write(site.join("a.pth"), "\u{feff}# comment\r\n../first\r\n").unwrap();
        assert_eq!(
            static_site_paths(&site).unwrap(),
            vec![site.clone(), first, second]
        );
        let marker = temp.path().join("executed");
        std::fs::write(
            site.join("a.pth"),
            format!(
                "# comment\r\nimport pathlib; pathlib.Path({:?}).touch()\r\n",
                marker
            ),
        )
        .unwrap();
        let error = static_site_paths(&site).unwrap_err();
        assert!(error.contains("a.pth:2: executable .pth code"));
        assert!(error.contains("--extension-path DIRECTORY"));
        assert!(!marker.exists());
    }

    #[test]
    fn extensionless_console_script_checks_imported_contracts() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let site = root.path().join("site");
        let packages = root.path().join("packages");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&site).unwrap();
        std::fs::create_dir(&packages).unwrap();
        std::fs::write(site.join("editable.pth"), "../packages\n").unwrap();
        let entry = bin.join("greeting");
        let dependency = packages.join("greeting.py");
        std::fs::write(
            &entry,
            "#!/usr/bin/env python3\nimport sys\nfrom greeting import main\nif __name__ == '__main__':\n    sys.exit(main())\n",
        )
        .unwrap();
        std::fs::write(&dependency, "def main():\n    print('hello')\n").unwrap();
        let mut options = BuildOptions::default();
        let mut args = [
            entry.as_os_str().to_owned(),
            "--site-packages".into(),
            site.into_os_string(),
        ]
        .into_iter();
        options.read(OsStr::new("check"), &mut args, true).unwrap();
        imre_compiler::check_file_with_options(&entry, None, &options.compile).unwrap();
        std::fs::write(
            &dependency,
            "status: int = True\ndef main():\n    print('hello')\n",
        )
        .unwrap();
        let error =
            imre_compiler::check_file_with_options(&entry, None, &options.compile).unwrap_err();
        assert!(error.contains("greeting.py:1:15"), "{error}");
        assert!(error.contains("expected int, got bool"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn selected_site_source_ownership_survives_alias_ordering() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir_in(".").unwrap();
        let site = temp.path().join("site");
        let alias = temp.path().join("alias");
        let third = temp.path().join("third");
        for root in [&site, &third] {
            std::fs::create_dir_all(root.join("sample")).unwrap();
        }
        symlink("site", &alias).unwrap();
        let poison = "status: int = True\ndef main():\n    print(status)\n";
        for root in [&site, &third] {
            std::fs::write(root.join("sample/__init__.py"), poison).unwrap();
        }
        let entry = temp.path().join("launch");
        std::fs::write(&entry, "#!/usr/bin/env python3\nimport sys\nfrom sample import main\nif __name__ == '__main__':\n    sys.exit(main())\n").unwrap();
        let physical = site.canonicalize().unwrap();
        let absolute_alias = std::path::absolute(&alias).unwrap();
        let check = |flags: Vec<OsString>| {
            let mut options = BuildOptions::default();
            let mut args = std::iter::once(entry.as_os_str().to_owned()).chain(flags);
            options.read(OsStr::new("check"), &mut args, true).unwrap();
            imre_compiler::check_file_with_options(&entry, None, &options.compile)
        };
        for flags in [
            vec![
                "--extension-path".into(),
                absolute_alias.clone().into_os_string(),
                "--site-packages".into(),
                physical.clone().into_os_string(),
            ],
            vec![
                "--site-packages".into(),
                physical.clone().into_os_string(),
                "--extension-path".into(),
                absolute_alias.into_os_string(),
            ],
            vec![
                "--extension-path".into(),
                physical.clone().into_os_string(),
                "--site-packages".into(),
                alias.as_os_str().to_owned(),
            ],
            vec![
                "--extension-path".into(),
                alias.as_os_str().to_owned(),
                "--site-packages".into(),
                site.as_os_str().to_owned(),
            ],
        ] {
            let error = check(flags).unwrap_err();
            assert!(
                error.contains(&format!(
                    "{}:1:15",
                    physical.join("sample/__init__.py").display()
                )),
                "{error}"
            );
            assert!(error.contains("expected int, got bool"), "{error}");
        }
        // An earlier, physically different third-party provider is not promoted merely
        // because a later marked site happens to contain a module with the same name.
        check(vec![
            "--extension-path".into(),
            third.into_os_string(),
            "--site-packages".into(),
            physical.into_os_string(),
        ])
        .unwrap();
    }
}
