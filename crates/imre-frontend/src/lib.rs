//! A shared Ruff and ty snapshot, lowered directly into semantic SSA.
#![forbid(unsafe_code)]

use imre_ir::{File, Problem, Program, Source, Span};
use ruff_db::files::{Files, system_path_to_file};
use ruff_db::system::{InMemorySystem, System, SystemPath};
use ruff_db::vendored::VendoredFileSystem;
use ruff_text_size::{Ranged, TextRange};
use std::sync::Arc;
use ty_python_core::program::ProgramSettings;

mod lower;
mod ssa;

/// A snapshot may be shared across readers. Updating inputs requires
/// exclusive access after readers have left the current revision.
#[salsa::db]
#[derive(Clone)]
struct Database {
    storage: salsa::Storage<Self>,
    files: Arc<Files>,
    system: InMemorySystem,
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
        &self.system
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

pub struct Session {
    db: Database,
    settings: ProgramSettings,
    current: Option<Arc<str>>,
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
        let db = Database {
            storage: salsa::Storage::default(),
            files: Arc::default(),
            system: InMemorySystem::default(),
            vendored: ty_vendored::file_system().clone(),
        };
        db.system
            .fs()
            .create_directory_all("/src")
            .map_err(|e| e.to_string())?;
        let mut settings = ProgramSettings::empty(&db.vendored);
        settings.python_version.version = ruff_python_ast::PythonVersion::PY314;
        settings.search_paths = ty_module_resolver::SearchPathSettings::new(vec!["/src".into()])
            .to_search_paths(
                &db.system,
                &db.vendored,
                &ty_module_resolver::FallibleStrategy,
            )
            .map_err(|e| e.to_string())?;
        settings.search_paths.try_register_static_roots(&db);
        Ok(Self {
            db,
            settings,
            current: None,
        })
    }

    pub fn compile(&mut self, source: Source) -> Result<Program, Problem> {
        let input_error = |s: String| Problem::new(ENTRY, Span::default(), s);
        if source.text.len() > u32::MAX as usize {
            return Err(input_error("source exceeds 32-bit byte offsets".into()));
        }
        if self.current.as_ref() != Some(&source.text) {
            self.db
                .system
                .fs()
                .write_file_all(PATH, source.text.as_bytes())
                .map_err(|e| input_error(e.to_string()))?;
            ruff_db::files::File::sync_path(&mut self.db, SystemPath::new(PATH));
            self.current = Some(source.text.clone());
        }
        let db = &self.db;
        let file = system_path_to_file(db, PATH).map_err(|e| input_error(e.to_string()))?;
        let owner = ty_python_core::Program::from_settings(db, &self.settings);
        let program_file = owner.program_file(db, file);
        let parsed = ruff_db::parsed::parsed_module(db, program_file.python_file(db)).load(db);
        if let Some(error) = parsed.errors().first() {
            return Err(Problem::new(
                ENTRY,
                range(error.location),
                error.error.to_string(),
            ));
        }
        if let Some(error) = parsed.unsupported_syntax_errors().first() {
            return Err(Problem::new(ENTRY, range(error.range), error.to_string()));
        }
        let index = ty_python_core::semantic_index(db, program_file);
        if let Some(error) = index.semantic_syntax_errors().first() {
            return Err(Problem::new(ENTRY, range(error.range), error.to_string()));
        }
        let shared = ty_python_core::nested_module_references(db, program_file);
        lower::translate(source, parsed.suite(), index, shared)
    }
}
