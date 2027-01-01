//! Python APIs that compile for WASI but cannot work there.
//!
//! WASI has no processes, signals, threads, users or permission bits, and
//! wasm32-wasip1 has no sockets (wasm32-wasip2 has them, over `wasi:sockets`).
//! The wasm32 runtime still links these modules: their system calls
//! fail with `ENOSYS` (raised as `OSError`) or report fixed values. A build for
//! a WASI target warns about each use the program's own sources make, so the
//! limitation shows before the program runs. The build still succeeds.

use std::path::Path;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextSize};

/// `(module, attribute, reason)`. A `None` attribute marks the whole module.
pub(crate) const UNSUPPORTED: &[(&str, Option<&str>, &str)] = &[
    ("subprocess", None, "WASI cannot start processes"),
    ("multiprocessing", None, "WASI cannot start processes"),
    (
        "concurrent.futures",
        Some("ProcessPoolExecutor"),
        "WASI cannot start processes",
    ),
    ("signal", None, "WASI has no signals"),
    (
        "socket",
        None,
        "wasm32-wasip1 has no sockets; build for wasm32-wasip2",
    ),
    (
        "ssl",
        None,
        "Imre's ssl uses OpenSSL, which is not built for WASI",
    ),
    ("threading", Some("Thread"), "wasm32-wasip1 has no threads"),
    (
        "concurrent.futures",
        Some("ThreadPoolExecutor"),
        "wasm32-wasip1 has no threads",
    ),
    ("pty", None, "WASI has no terminals"),
    ("termios", None, "WASI has no terminals"),
    ("pwd", None, "WASI has no user database"),
    ("grp", None, "WASI has no user database"),
    ("resource", None, "WASI has no resource limits"),
    ("os", Some("fork"), "WASI cannot start processes"),
    ("os", Some("forkpty"), "WASI cannot start processes"),
    ("os", Some("execv"), "WASI cannot start processes"),
    ("os", Some("execve"), "WASI cannot start processes"),
    ("os", Some("execvp"), "WASI cannot start processes"),
    ("os", Some("execvpe"), "WASI cannot start processes"),
    ("os", Some("execl"), "WASI cannot start processes"),
    ("os", Some("execlp"), "WASI cannot start processes"),
    ("os", Some("spawnv"), "WASI cannot start processes"),
    ("os", Some("posix_spawn"), "WASI cannot start processes"),
    ("os", Some("posix_spawnp"), "WASI cannot start processes"),
    ("os", Some("system"), "WASI cannot start processes"),
    ("os", Some("popen"), "WASI cannot start processes"),
    ("os", Some("wait"), "WASI cannot start processes"),
    ("os", Some("waitpid"), "WASI cannot start processes"),
    ("os", Some("waitid"), "WASI cannot start processes"),
    (
        "os",
        Some("waitstatus_to_exitcode"),
        "WASI cannot start processes",
    ),
    ("os", Some("kill"), "WASI has no signals"),
    ("os", Some("killpg"), "WASI has no signals"),
    ("os", Some("pipe"), "WASI has no pipes"),
    ("os", Some("mkfifo"), "WASI has no pipes"),
    ("os", Some("dup2"), "WASI cannot renumber descriptors"),
    ("os", Some("openpty"), "WASI has no terminals"),
    (
        "os",
        Some("setsid"),
        "WASI has no sessions or process groups",
    ),
    (
        "os",
        Some("getsid"),
        "WASI has no sessions or process groups",
    ),
    (
        "os",
        Some("setpgid"),
        "WASI has no sessions or process groups",
    ),
    (
        "os",
        Some("getpgid"),
        "WASI has no sessions or process groups",
    ),
    ("os", Some("chmod"), "WASI has no permission bits"),
    ("os", Some("fchmod"), "WASI has no permission bits"),
    ("os", Some("lchmod"), "WASI has no permission bits"),
    ("os", Some("umask"), "WASI has no permission bits"),
    ("os", Some("chown"), "WASI has no file owners"),
    ("os", Some("fchown"), "WASI has no file owners"),
    ("os", Some("lchown"), "WASI has no file owners"),
    ("shutil", Some("chown"), "WASI has no file owners"),
    ("shutil", Some("copymode"), "WASI has no permission bits"),
    ("shutil", Some("copystat"), "WASI has no permission bits"),
    (
        "shutil",
        Some("copy"),
        "it copies permission bits, which WASI does not have; use shutil.copyfile",
    ),
    (
        "shutil",
        Some("copy2"),
        "it copies permission bits, which WASI does not have; use shutil.copyfile",
    ),
    (
        "shutil",
        Some("copytree"),
        "it copies permission bits, which WASI does not have",
    ),
    ("os", Some("spawnl"), "WASI cannot start processes"),
    ("os", Some("spawnlp"), "WASI cannot start processes"),
    ("os", Some("spawnvp"), "WASI cannot start processes"),
    ("os", Some("execle"), "WASI cannot start processes"),
    ("os", Some("execlpe"), "WASI cannot start processes"),
    ("os", Some("wait3"), "WASI cannot start processes"),
    ("os", Some("wait4"), "WASI cannot start processes"),
    (
        "os",
        Some("register_at_fork"),
        "WASI cannot start processes",
    ),
    (
        "os",
        Some("setpgrp"),
        "WASI has no sessions or process groups",
    ),
    (
        "os",
        Some("getpgrp"),
        "WASI has no sessions or process groups",
    ),
    ("os", Some("getresuid"), "WASI has no users"),
    ("os", Some("getresgid"), "WASI has no users"),
    ("os", Some("setresuid"), "WASI has no users"),
    ("os", Some("setresgid"), "WASI has no users"),
    ("os", Some("getlogin"), "WASI has no users"),
    ("os", Some("getuid"), "WASI has no users"),
    ("os", Some("geteuid"), "WASI has no users"),
    ("os", Some("getgid"), "WASI has no users"),
    ("os", Some("getegid"), "WASI has no users"),
    ("os", Some("getgroups"), "WASI has no users"),
    ("os", Some("setuid"), "WASI has no users"),
    ("os", Some("seteuid"), "WASI has no users"),
    ("os", Some("setreuid"), "WASI has no users"),
    ("os", Some("setgid"), "WASI has no users"),
    ("os", Some("setegid"), "WASI has no users"),
    ("os", Some("setregid"), "WASI has no users"),
    ("os", Some("setgroups"), "WASI has no users"),
    (
        "os",
        Some("fchdir"),
        "WASI has no working-directory descriptors",
    ),
];

/// Attributes that mean the same thing on any object: `stat` results and
/// `pathlib.Path` methods, which the check cannot type.
pub(crate) const UNSUPPORTED_ATTRIBUTES: &[(&str, &str)] = &[
    ("st_uid", "WASI has no file owners; it is always 0"),
    ("st_gid", "WASI has no file owners; it is always 0"),
    (
        "st_mode",
        "WASI has no permission bits; only the file-type bits are set",
    ),
    ("chmod", "WASI has no permission bits"),
    ("lchmod", "WASI has no permission bits"),
];

/// One use of an unsupported API in a source file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Use {
    pub line: usize,
    pub column: usize,
    /// `module` or `module.attribute`.
    pub item: String,
    pub reason: &'static str,
}

fn module_entry(module: &str) -> Option<&'static str> {
    UNSUPPORTED
        .iter()
        .find(|(m, attribute, _)| *m == module && attribute.is_none())
        .map(|(_, _, reason)| *reason)
}

fn attribute_entry(module: &str, attribute: &str) -> Option<&'static str> {
    UNSUPPORTED
        .iter()
        .find(|(m, a, _)| *m == module && *a == Some(attribute))
        .map(|(_, _, reason)| *reason)
}

/// Uses of unsupported APIs in `source`, in source order. A source that does
/// not parse yields none; the compiler reports its syntax errors itself.
pub(crate) fn unsupported_uses(source: &str) -> Vec<Use> {
    let Ok(parsed) = ruff_python_parser::parse_module(source) else {
        return Vec::new();
    };
    let mut finder = Finder {
        source,
        aliases: Vec::new(),
        uses: Vec::new(),
    };
    finder.visit_body(parsed.suite());
    finder.uses.sort_by_key(|u| (u.line, u.column));
    finder.uses
}

struct Finder<'s> {
    source: &'s str,
    /// Local names bound to a module by `import`, with the module's name.
    aliases: Vec<(String, String)>,
    uses: Vec<Use>,
}

impl Finder<'_> {
    fn report(&mut self, at: TextSize, item: String, reason: &'static str) {
        let before = &self.source[..at.to_usize()];
        let line = before.matches('\n').count() + 1;
        let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
        self.uses.push(Use {
            line,
            column,
            item,
            reason,
        });
    }

    fn module_of(&self, name: &str) -> Option<&str> {
        self.aliases
            .iter()
            .rev()
            .find(|(local, _)| local == name)
            .map(|(_, module)| module.as_str())
    }

    /// The dotted module an expression names, e.g. `concurrent.futures`.
    fn dotted(&self, expr: Expr<'_>) -> Option<String> {
        match expr.classify() {
            ruff_python_ast::ExprKind::Name(name) => self.module_of(name.id()).map(str::to_owned),
            ruff_python_ast::ExprKind::Attribute(attribute) => self
                .dotted(attribute.value())
                .map(|base| format!("{base}.{}", attribute.attr().as_str())),
            _ => None,
        }
    }
}

impl<'a> Visitor<'a> for Finder<'_> {
    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        match stmt.classify() {
            ruff_python_ast::StmtKind::Import(import) => {
                for alias in import.names() {
                    let module = alias.name().as_str();
                    if let Some(reason) = module_entry(module) {
                        self.report(alias.start(), module.to_owned(), reason);
                    }
                    // `import a.b` binds `a`; `import a.b as c` binds `c` to `a.b`.
                    let (local, bound) = match alias.asname() {
                        Some(asname) => (asname.as_str(), module),
                        None => {
                            let top = module.split('.').next().unwrap_or(module);
                            (top, top)
                        }
                    };
                    self.aliases.push((local.to_owned(), bound.to_owned()));
                }
            }
            ruff_python_ast::StmtKind::ImportFrom(import) if import.level() == 0 => {
                let Some(module) = import.module().map(|m| m.as_str()) else {
                    return;
                };
                if let Some(reason) = module_entry(module) {
                    self.report(import.start(), module.to_owned(), reason);
                    return;
                }
                for alias in import.names() {
                    let name = alias.name().as_str();
                    let submodule = format!("{module}.{name}");
                    if let Some(reason) = attribute_entry(module, name) {
                        self.report(alias.start(), submodule, reason);
                    } else if let Some(reason) = module_entry(&submodule) {
                        self.report(alias.start(), submodule, reason);
                    } else {
                        let local = alias.asname().unwrap_or_else(|| alias.name());
                        self.aliases.push((local.as_str().to_owned(), submodule));
                    }
                }
            }
            _ => walk_stmt(self, stmt.classify()),
        }
    }

    fn visit_expr(&mut self, expr: Expr<'a>) {
        if let ruff_python_ast::ExprKind::Attribute(attribute) = expr.classify() {
            let name = attribute.attr().as_str();
            if let Some(module) = self.dotted(attribute.value()) {
                if let Some(reason) = attribute_entry(&module, name) {
                    self.report(attribute.start(), format!("{module}.{name}"), reason);
                }
            } else if let Some((_, reason)) =
                UNSUPPORTED_ATTRIBUTES.iter().find(|(a, _)| *a == name)
            {
                self.report(attribute.start(), format!(".{name}"), reason);
            }
        }
        walk_expr(self, expr.classify());
    }
}

/// The warning lines for one source file, as the driver prints them.
/// Whether an entry applies to `target`: sockets exist from wasm32-wasip2 on,
/// threads on wasm32-wasip1-threads and on wasm32-wasip3 (cooperative threads,
/// wasm/coop).
fn applies(item: &str, target: &str) -> bool {
    let sockets = target.contains("wasip2") || target.contains("wasip3");
    let threads = target.ends_with("-threads") || target.contains("wasip3");
    let is_socket = item == "socket" || item.starts_with("socket.");
    let is_thread = item == "threading.Thread" || item == "concurrent.futures.ThreadPoolExecutor";
    !(sockets && is_socket || threads && is_thread)
}

pub(crate) fn warnings(path: &Path, source: &str, target: &str) -> Vec<String> {
    unsupported_uses(source)
        .into_iter()
        .filter(|u| applies(&u.item, target))
        .map(|u| {
            format!(
                "warning: {}:{}:{}: `{}` is not supported on {target} ({}); operations that need it raise OSError",
                path.display(),
                u.line,
                u.column,
                u.item,
                u.reason
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(source: &str) -> Vec<(usize, String)> {
        unsupported_uses(source)
            .into_iter()
            .map(|u| (u.line, u.item))
            .collect()
    }

    #[test]
    fn finds_modules_attributes_and_aliases() {
        let source = "\
import subprocess
import os as system
from signal import SIGINT
from concurrent.futures import ProcessPoolExecutor, wait
import concurrent.futures
from os import path, fork as f
print(os)
system.kill(1, 2)
system.getcwd()
concurrent.futures.ThreadPoolExecutor
os.stat('.').st_uid
";
        assert_eq!(
            items(source),
            [
                (1, "subprocess".into()),
                (3, "signal".into()),
                (4, "concurrent.futures.ProcessPoolExecutor".into()),
                (6, "os.fork".into()),
                (8, "os.kill".into()),
                (10, "concurrent.futures.ThreadPoolExecutor".into()),
                (11, ".st_uid".into()),
            ]
        );
    }

    #[test]
    fn supported_programs_have_no_uses() {
        let source =
            "import os, sys, asyncio\nfrom pathlib import Path\nprint(os.getcwd(), Path('.'))\n";
        assert!(unsupported_uses(source).is_empty());
    }

    #[test]
    fn sockets_warn_only_before_preview_2() {
        let source = "import socket\nimport ssl\n";
        let path = Path::new("p.py");
        assert_eq!(warnings(path, source, "wasm32-wasip1").len(), 2);
        let p2 = warnings(path, source, "wasm32-wasip2");
        assert_eq!(p2.len(), 1);
        assert!(p2[0].contains("`ssl`"));
    }

    #[test]
    fn threads_warn_only_without_threads() {
        let source = "import threading\nthreading.Thread(target=print)\n";
        let path = Path::new("p.py");
        assert_eq!(warnings(path, source, "wasm32-wasip1").len(), 1);
        assert!(warnings(path, source, "wasm32-wasip1-threads").is_empty());
        assert!(warnings(path, source, "wasm32-wasip3").is_empty());
    }

    #[test]
    fn every_entry_has_a_reason() {
        assert!(
            UNSUPPORTED
                .iter()
                .all(|(m, _, r)| !m.is_empty() && !r.is_empty())
        );
    }
}
