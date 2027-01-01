use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use imre_compiler::{CompileOptions, IntegerSemantics};

use super::build_output::Verbosity;
use super::{Allocator, USAGE};

const DEFAULT_NATIVE_OPT_LEVEL: &str = match option_env!("IMRE_DEFAULT_NATIVE_OPT_LEVEL") {
    None => "3",
    Some(level) if matches!(level.as_bytes(), [b'0'..=b'3']) => level,
    Some(_) => panic!("IMRE_DEFAULT_NATIVE_OPT_LEVEL expects 0, 1, 2, or 3"),
};

pub(super) const MODULE_LAUNCH: &str = "native-only Imre does not support -m or directory/ZIP launchers. Pass the entry .py file and use --module-root DIRECTORY with imre build or imre run.";
pub(super) const DYNAMIC_IMPORT: &str = "native-only Imre does not support --include-module. Import the module explicitly in source and use --extension-path DIRECTORY if needed.";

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
            let line = line.trim_end_matches(imre_ast::strings::python_whitespace);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let directory_text = directory
                .to_str()
                .ok_or("site-packages paths must be valid UTF-8")?;
            let path = ruff_db::system::SystemPath::absolute(line, directory_text)
                .as_std_path()
                .to_owned();
            if path.exists() && !paths.contains(&path) {
                if !path.is_dir() {
                    return Err(format!(
                        "{}:{}: declarative AOT site path is not a directory: {}\n  help: extract the sources and use --extension-path DIRECTORY",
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
    pub clif_path: Option<PathBuf>,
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
    pub strip: Strip,
    pub relro: Relro,
    pub args: Vec<OsString>,
    pub verbose: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub(super) enum Strip {
    #[default]
    Default,
    None,
    DebugInfo,
    Symbols,
}

impl Strip {
    /// Explicit choices override the platform default. Keep the normal
    /// executable symbol table unless the user asks to discard it.
    pub fn linker_flag(self, strip_debug: bool) -> Option<&'static str> {
        match self {
            Self::Symbols => Some("-Wl,--strip-all"),
            Self::Default if !strip_debug => None,
            Self::Default | Self::DebugInfo => Some("-Wl,--strip-debug"),
            Self::None => None,
        }
    }
}

#[derive(Default)]
pub(super) enum Relro {
    #[default]
    Full,
    Partial,
    Off,
}

#[derive(Debug)]
enum Definitions {
    Reachable,
    All,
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
        let executable = command != "check";
        let env_definitions = if executable {
            options.read(command, &mut environment_flags()?.into_iter(), false)?
        } else {
            None
        };
        let definitions = options.read(command, args, true)?.or(env_definitions);
        options.select_definitions(definitions, executable)?;
        options.add_pythonpath()?;
        Ok(options)
    }

    fn select_definitions(
        &mut self,
        explicit: Option<Definitions>,
        reachable_by_default: bool,
    ) -> Result<(), String> {
        let profile = self.compile.entry_profile.is_some();
        self.compile.reachable_only = match explicit {
            Some(Definitions::All) if profile => {
                return Err("--all-definitions cannot be combined with --entry-profile".into());
            }
            Some(Definitions::All) => false,
            Some(Definitions::Reachable) => true,
            None => profile || reachable_by_default,
        };
        Ok(())
    }

    /// Code generation and linker flags stay separate from Python's environment and arguments.
    pub(super) fn for_python(
        invocation: crate::python_command::Invocation,
    ) -> Result<Self, String> {
        use crate::python_command::Invocation;
        let flags = match &invocation {
            Invocation::Command(command) => &command.flags,
            Invocation::Script { flags, .. } => flags,
        };
        let mut options = Self::initial();
        let definitions = if flags.isolated {
            None
        } else {
            options.read(
                OsStr::new("run"),
                &mut environment_flags()?.into_iter(),
                false,
            )?
        };
        options.select_definitions(definitions, true)?;
        if !flags.ignore_environment {
            options.add_pythonpath()?;
        }
        options.verbosity = Verbosity::Quiet;
        if options.module_root.is_some() {
            return Err(
                "--module-root requires imre build or imre run. Use --extension-path for script and -c launches."
                    .into(),
            );
        }
        match invocation {
            Invocation::Command(command) => {
                options.source_path = Some("-c".into());
                options.compile.command = Some(command);
            }
            Invocation::Script {
                path,
                flags,
                executable,
            } => {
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
        let stdlib = options.compile.stdlib_dir.clone().or_else(|| {
            let directory = layout.stdlib_dir();
            directory.is_dir().then_some(directory)
        });
        let venv = layout.venv_system_site;
        let user_site_enabled = !flags.no_site
            && imre_ast::layout::InterpreterLayout::user_site_enabled(flags.no_user_site, venv)
                == Some(true);
        let user_site = if user_site_enabled {
            imre_ast::layout::InterpreterLayout::user_base()
                .map(|base| layout.user_site(&base))
                .filter(|p| p.is_dir())
                .map(|p| std::path::absolute(p).map_err(|e| e.to_string()))
                .transpose()?
        } else {
            None
        };
        let mut site_dirs = Vec::new();
        if !flags.no_site {
            let mut prefix_sites = layout.site_packages(true);
            let venv_site = venv.and_then(|_| prefix_sites.next());
            for dir in venv_site.into_iter().chain(user_site).chain(prefix_sites) {
                if dir.is_dir() {
                    site_dirs.extend(
                        static_site_paths(&dir)
                            .map_err(|e| format!("{e}\n  Use -S to skip site directories."))?,
                    );
                }
            }
            for root in options
                .compile
                .extension_paths
                .iter()
                .chain(&stdlib)
                .chain(&site_dirs)
            {
                for hook in std::iter::once("sitecustomize")
                    .chain(user_site_enabled.then_some("usercustomize"))
                {
                    if root.join(format!("{hook}.py")).is_file()
                        || root.join(hook).join("__init__.py").is_file()
                    {
                        return Err(format!(
                            "{}: native-only Imre cannot run {hook}. Use -S and import required setup explicitly.",
                            root.display()
                        ));
                    }
                }
            }
        }
        options.compile.python_layout = Some(layout.into());
        options.compile.stdlib_dir = stdlib;
        options.compile.site_dirs = site_dirs;
        Ok(options)
    }

    /// Append Python import roots after the explicit compiler search paths.
    fn add_pythonpath(&mut self) -> Result<(), String> {
        let Some(paths) = env::var_os("PYTHONPATH").filter(|value| !value.is_empty()) else {
            return Ok(());
        };
        for path in env::split_paths(&paths) {
            let path = if path.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                path
            };
            if path.exists() {
                self.add_extension_path(path)?;
            }
        }
        Ok(())
    }

    fn read(
        &mut self,
        command: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
        command_line: bool,
    ) -> Result<Option<Definitions>, String> {
        let mut definitions = None;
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
            if flag == "-m" {
                return Err(MODULE_LAUNCH.into());
            }
            if flag == "--include-module" {
                return Err(DYNAMIC_IMPORT.into());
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
                && flag != "--stdlib-dir"
                && flag != "--extension-path"
                && flag != "--site-packages"
                && flag != "--reachable-only"
                && flag != "--all-definitions"
                && flag != "--entry-profile"
            {
                return Err(format!(
                    "Unknown option for imre check: {}\n{USAGE}",
                    flag.display()
                ));
            }
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{} requires a value", flag.display()))
            };
            match flag.to_str() {
                Some("--") if command_line && command == "run" => break,
                Some("-q" | "--quiet") => self.verbosity = Verbosity::Quiet,
                Some("-v" | "--verbose") => self.verbosity = Verbosity::Verbose,
                Some("--no-cache") => self.no_cache = true,
                Some("--whole-program") => self.whole_program = true,
                Some("--plain-native") => self.compile.plain_native = true,
                Some("--entry-profile") => {
                    self.compile.entry_profile = Some(value()?.into());
                }
                Some("--reachable-only") => definitions = Some(Definitions::Reachable),
                Some("--all-definitions") => definitions = Some(Definitions::All),
                Some("--module-root") => self.module_root = Some(value()?.into()),
                Some("--stdlib-dir") => {
                    let directory = PathBuf::from(value()?);
                    if !directory.is_dir() {
                        return Err(format!(
                            "expected a standard library directory: {}",
                            directory.display()
                        ));
                    }
                    self.compile.stdlib_dir =
                        Some(std::path::absolute(directory).map_err(|e| e.to_string())?);
                }
                Some("--extension-path") => {
                    let path: PathBuf = value()?.into();
                    self.add_extension_path(path)?;
                }
                Some("--site-packages") => {
                    let directory: PathBuf = value()?.into();
                    for path in static_site_paths(&directory)? {
                        self.add_extension_path(path)?;
                    }
                }
                Some("-o") if command == "build" => self.output = Some(value()?.into()),
                Some("--runtime") => self.runtime = Some(value()?.into()),
                Some("--emit-llvm") => self.llvm_path = Some(value()?.into()),
                Some("--emit-clif") => self.clif_path = Some(value()?.into()),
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
                Some("--keep-debug") => self.link.strip = Strip::None,
                Some("--verbose-link") => self.link.verbose = true,
                Some("-C") => {
                    let value = value()?;
                    self.codegen(value.to_str().ok_or("-C expects a UTF-8 option")?)?;
                }
                Some(arg) if arg.starts_with("-C") => self.codegen(&arg[2..])?,
                _ => return Err(format!("Unknown option: {}\n{USAGE}", flag.display())),
            }
        }
        Ok(definitions)
    }

    fn add_extension_path(&mut self, path: PathBuf) -> Result<(), String> {
        if !path.is_dir() {
            return Err(format!(
                "{}: native-only imports require a directory. Extract any archive and use --extension-path DIRECTORY.",
                path.display()
            ));
        }
        self.compile.extension_paths.push(path);
        Ok(())
    }
}

impl BuildOptions {
    fn codegen(&mut self, option: &str) -> Result<(), String> {
        if let Some(mode) = option.strip_prefix("int-overflow=") {
            self.compile.policy.integers = match mode {
                "python" => IntegerSemantics::Python,
                "wrap64" => IntegerSemantics::Wrap64,
                _ => return Err("-C int-overflow expects python or wrap64".to_owned()),
            };
            return Ok(());
        }
        self.link.codegen(option)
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
                self.strip = match level {
                    "debuginfo" => Strip::DebugInfo,
                    "none" => Strip::None,
                    "symbols" => Strip::Symbols,
                    _ => return Err("-C strip expects debuginfo, none, or symbols".to_owned()),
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
    fn profiles_restrict_even_strict_checks_and_reject_conflicting_flags() {
        let check = |flags: &[&str]| {
            BuildOptions::parse(OsStr::new("check"), &mut flags.iter().map(OsString::from))
                .map(|options| options.compile.reachable_only)
        };
        assert!(!check(&[]).unwrap());
        assert!(check(&["--entry-profile", "p.json"]).unwrap());
        for flags in [
            ["--all-definitions", "--entry-profile", "p.json"],
            ["--entry-profile", "p.json", "--all-definitions"],
        ] {
            assert!(check(&flags).unwrap_err().contains("--all-definitions"));
        }
    }

    #[test]
    fn plain_native_is_an_opt_in_codegen_mode() {
        for command in ["build", "run", "check"] {
            let mut options = BuildOptions::initial();
            assert!(!options.compile.plain_native);
            let mut args = ["main.py", "--plain-native"]
                .map(OsString::from)
                .into_iter();
            let result = options.read(OsStr::new(command), &mut args, true);
            assert_eq!(result.is_ok(), command != "check");
            assert_eq!(options.compile.plain_native, command != "check");
            assert_eq!(options.optimization, DEFAULT_NATIVE_OPT_LEVEL);
        }
    }

    #[test]
    fn integer_wrapping_requires_an_explicit_option() {
        for command in ["build", "run"] {
            for (flags, expected) in [
                (vec!["-Cint-overflow=wrap64"], true),
                (
                    vec!["-C", "int-overflow=wrap64", "-Cint-overflow=python"],
                    false,
                ),
            ] {
                let mut options = BuildOptions::initial();
                assert!(!options.compile.policy.wraps_integers());
                let mut args = std::iter::once("main.py").chain(flags).map(OsString::from);
                options.read(OsStr::new(command), &mut args, true).unwrap();
                assert_eq!(options.compile.policy.wraps_integers(), expected);
            }
        }
        assert!(
            BuildOptions::initial()
                .codegen("int-overflow=assume")
                .is_err()
        );
    }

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
    fn dynamic_entry_flags_are_rejected_on_every_command() {
        for command in ["build", "run", "check"] {
            for (flag, expected) in [("-m", MODULE_LAUNCH), ("--include-module", DYNAMIC_IMPORT)] {
                let mut options = BuildOptions::default();
                let mut args = [flag, "pkg.entry"].map(OsString::from).into_iter();
                assert_eq!(
                    options
                        .read(OsStr::new(command), &mut args, true)
                        .unwrap_err(),
                    expected
                );
            }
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
        // An earlier directory takes precedence over the malformed later package.
        std::fs::write(
            third.join("sample/__init__.py"),
            "def main():\n    print('ok')\n",
        )
        .unwrap();
        check(vec![
            "--extension-path".into(),
            third.into_os_string(),
            "--site-packages".into(),
            physical.into_os_string(),
        ])
        .unwrap();
    }
}
