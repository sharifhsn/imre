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

impl Session {
    pub fn new() -> Result<Self, String> {
        let system = InMemorySystem::default();
        system
            .fs()
            .create_directory_all("/src")
            .map_err(|e| e.to_string())?;
        Self::with_system(Storage::Memory(system), vec!["/src".into()])
    }

    /// Search roots are explicit. Never import or execute the host interpreter.
    pub fn project(roots: &[String]) -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let cwd = SystemPath::from_std_path(&cwd).ok_or("project path is not UTF-8")?;
        let dirs = roots
            .iter()
            .map(|s| SystemPath::absolute(s.as_str(), cwd))
            .collect();
        Self::with_system(Storage::Disk(OsSystem::new(cwd)), dirs)
    }

    fn with_system(system: Storage, roots: Vec<SystemPathBuf>) -> Result<Self, String> {
        let db = Database {
            storage: salsa::Storage::default(),
            files: Arc::default(),
            system,
            vendored: ty_vendored::file_system().clone(),
        };
        let mut settings = ProgramSettings::empty(&db.vendored);
        settings.python_version.version = ruff_python_ast::PythonVersion::PY314;
        settings.search_paths = ty_module_resolver::SearchPathSettings::new(roots)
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
        self.compile_input(PATH, Some(source))
    }

    pub fn compile_path(&mut self, path: &str) -> Result<Program, String> {
        self.compile_input(path, None).map_err(|e| {
            if let Some(source) = self.sources.get(e.file.index()) {
                let (line, col) = source.position(e.span.start);
                format!("{}:{line}:{col}: Imre: {}", source.name, e.message)
            } else {
                format!("{path}: Imre: {}", e.message)
            }
        })
    }

    fn compile_input(&mut self, path: &str, source: Option<Source>) -> Result<Program, Problem> {
        let mut ir = Program::default();
        let db = &self.db;
        let absolute = SystemPath::absolute(path, db.system.as_system().current_directory());
        let result = system_path_to_file(db, &absolute)
            .map_err(|e| Problem::new(ENTRY, Span::default(), e.to_string()))
            .and_then(|file| graph::compile(db, &self.settings, file, source, &mut ir));
        if let Err(problem) = result {
            self.sources = ir.files;
            return Err(problem);
        }
        self.sources.clear();
        Ok(ir)
    }
}
