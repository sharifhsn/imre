//! A shared Ruff and ty snapshot, lowered directly into semantic SSA.
#![forbid(unsafe_code)]

use imre_ir::{File, Problem, Program, Source, Span};
use ruff_db::files::{Files, system_path_to_file};
use ruff_db::system::{InMemorySystem, OsSystem, System, SystemPath, SystemPathBuf};
use ruff_db::vendored::VendoredFileSystem;
use ruff_text_size::{Ranged, TextRange};
use std::sync::Arc;
use ty_python_core::program::ProgramSettings;

mod graph;
mod lower;
mod providers;
mod ssa;

/// A snapshot may be shared across readers. Updating inputs requires
/// exclusive access after readers have left the current revision.
#[salsa::db]
#[derive(Clone)]
struct Database {
    storage: salsa::Storage<Self>,
    files: Arc<Files>,
    system: Storage,
    vendored: VendoredFileSystem,
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
impl ruff_db::Db for Database {
    fn vendored(&self) -> &VendoredFileSystem {
        &self.vendored
    }
    fn system(&self) -> &dyn System {
        self.system.as_system()
    }
    fn files(&self) -> &Files {
        &self.files
    }
}

#[salsa::db]
impl ty_module_resolver::Db for Database {}

#[salsa::db]
impl ty_python_core::Db for Database {
    fn should_check_file(&self, file: ruff_db::files::File) -> bool {
        !file.path(self).is_vendored_path()
    }
}

#[derive(Clone)]
enum Storage {
    Memory(InMemorySystem),
    Disk(OsSystem),
}

impl Storage {
    fn as_system(&self) -> &dyn System {
        match self {
            Self::Memory(s) => s,
            Self::Disk(s) => s,
        }
    }
}

pub struct Session {
    db: Database,
    settings: ProgramSettings,
    current: Option<Arc<str>>,
    sources: Vec<Source>,
}

pub(crate) fn range(r: TextRange) -> Span {
    Span::new(r.start().to_u32(), r.end().to_u32())
}

pub(crate) fn span(node: impl Ranged) -> Span {
    range(node.range())
}

const ENTRY: File = File::new(0);
const PATH: &str = "/src/__main__.py";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery<'a> {
    /// Imports in initializers and any modules requested by a previous
    /// solve. Names, unlike local symbol IDs, survive graph expansion.
    Demand(&'a std::collections::BTreeSet<String>),
    All,
}

impl Session {
    pub fn new() -> Result<Self, String> {
        let system = InMemorySystem::default();
        system
            .fs()
            .create_directory_all("/src")
            .map_err(|e| e.to_string())?;
        Self::with_system(Storage::Memory(system), vec!["/src".into()], None)
    }

    /// Search roots are explicit. Never import or execute the host interpreter.
    pub fn project(roots: &[String], stdlib: Option<&str>) -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let cwd = SystemPath::from_std_path(&cwd).ok_or("project path is not UTF-8")?;
        let dirs = roots
            .iter()
            .map(|s| SystemPath::absolute(s.as_str(), cwd))
            .collect();
        let stdlib = stdlib.map(|root| SystemPath::absolute(root, cwd));
        Self::with_system(Storage::Disk(OsSystem::new(cwd)), dirs, stdlib)
    }

    fn with_system(
        system: Storage,
        roots: Vec<SystemPathBuf>,
        stdlib: Option<SystemPathBuf>,
    ) -> Result<Self, String> {
        let db = Database {
            storage: salsa::Storage::default(),
            files: Arc::default(),
            system,
            vendored: ty_vendored::file_system().clone(),
        };
        let mut settings = ProgramSettings::empty(&db.vendored);
        settings.python_version.version = ruff_python_ast::PythonVersion::PY314;
        let mut paths = ty_module_resolver::SearchPathSettings::new(roots);
        paths.real_stdlib_path = stdlib;
        settings.search_paths = paths
            .to_search_paths(
                db.system.as_system(),
                &db.vendored,
                &ty_module_resolver::FallibleStrategy,
            )
            .map_err(|e| e.to_string())?;
        settings.search_paths.try_register_static_roots(&db);
        Ok(Self {
            db,
            settings,
            current: None,
            sources: vec![],
        })
    }

    /// Notify Salsa about a changed input in an open project.
    pub fn sync(&mut self, path: &str) {
        let absolute = SystemPath::absolute(path, self.db.system.as_system().current_directory());
        ruff_db::files::File::sync_path(&mut self.db, &absolute);
    }

    /// Update an editor file under the in-memory search root.
    pub fn update(&mut self, relative: &str, src: &str) -> Result<(), String> {
        let Storage::Memory(system) = &self.db.system else {
            return Err("editor input requires an in-memory session".into());
        };
        let path = SystemPath::absolute(relative, "/src");
        if !path.starts_with("/src") || path.as_str() == "/src" {
            return Err("expected a path within /src".into());
        }
        system
            .fs()
            .create_directory_all(path.parent().unwrap())
            .map_err(|e| e.to_string())?;
        system
            .fs()
            .write_file_all(&path, src.as_bytes())
            .map_err(|e| e.to_string())?;
        ruff_db::files::File::sync_path(&mut self.db, &path);
        if path.as_str() == PATH {
            self.current = None;
        }
        Ok(())
    }

    pub fn compile(&mut self, source: Source) -> Result<Program, Problem> {
        if self.current.as_ref() != Some(&source.text) {
            self.update("__main__.py", &source.text)
                .map_err(|s| Problem::new(ENTRY, Span::default(), s))?;
            self.current = Some(source.text.clone());
        }
        self.compile_input(PATH, Some(source), Discovery::All)
    }

    pub fn compile_path(&mut self, path: &str) -> Result<Program, String> {
        self.discover_path(path, Discovery::All)
    }

    /// Reachability-driven consumers can start from initializer imports.
    /// Reuse the Salsa snapshot for any expansion, without carrying over
    /// program-local IDs or analysis facts.
    pub fn discover_path(
        &mut self,
        path: &str,
        discovery: Discovery<'_>,
    ) -> Result<Program, String> {
        self.compile_input(path, None, discovery).map_err(|e| {
            if let Some(source) = self.sources.get(e.file.index()) {
                let (line, col) = source.position(e.span.start);
                format!("{}:{line}:{col}: Imre: {}", source.name, e.message)
            } else {
                format!("{path}: Imre: {}", e.message)
            }
        })
    }

    fn compile_input(
        &mut self,
        path: &str,
        source: Option<Source>,
        discovery: Discovery<'_>,
    ) -> Result<Program, Problem> {
        let mut ir = Program::default();
        let db = &self.db;
        let absolute = SystemPath::absolute(path, db.system.as_system().current_directory());
        let result = system_path_to_file(db, &absolute)
            .map_err(|e| Problem::new(ENTRY, Span::default(), e.to_string()))
            .and_then(|file| graph::compile(db, &self.settings, file, source, &mut ir, discovery));
        if let Err(problem) = result {
            self.sources = ir.files;
            return Err(problem);
        }
        self.sources.clear();
        Ok(ir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dedicated_standard_library_can_supply_types() {
        for (root, expected) in [(None, None), (Some("/lib".into()), Some("x=10"))] {
            let system = InMemorySystem::default();
            for dir in ["/lib", "/src"] {
                system.fs().create_directory_all(dir).unwrap();
            }
            system.fs().write_file_all("/lib/types.py", "x=10").unwrap();
            system.fs().write_file_all("/src/types.py", "x=1").unwrap();
            let mut session =
                Session::with_system(Storage::Memory(system), vec!["/src".into()], root).unwrap();
            let p = session
                .compile(Source {
                    name: "app.py".into(),
                    text: "import types\nprint(types.x)".into(),
                })
                .unwrap();
            assert_eq!(p.files.get(1).map(|f| f.text.as_ref()), expected);
        }
    }
}
