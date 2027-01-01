//! Python syntax and metadata shared by native compilation and runtime helpers.

/// Default wire format shared by Python 3.14 marshal writers and the module export.
pub const MARSHAL_VERSION: i32 = 5;

/// Native archives in import order. The first filename carries the wheel ABI tag.
pub const NATIVE_ARCHIVE_EXTENSIONS: [&str; 2] = ["imre1.a", "imre.a"];

/// Unicode Character Database version shipped with the target CPython 3.14 release.
pub const UNICODE_DATA_VERSION: &str = "16.0.0";

/// Heap operations shared by the compiler and native runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Heap {
    Heapify,
    Push,
    Pop,
    Replace,
    PushPop,
    Select,
    Merge,
}

pub mod class_attributes;
pub mod document;
#[cfg(target_os = "linux")]
pub mod epoll;
pub mod exceptions;
pub mod format_grammar;
pub mod indentation;
pub mod layout;
pub mod lzma;
pub mod markup;
pub mod numbers;
pub mod posixpath;
pub mod providers;
pub mod python_ast;
pub mod source_arguments;
pub mod source_encoding;
pub mod sqlite;
pub mod startup;
pub mod statistics;
pub mod strings;
pub mod tokenizer;
pub mod zlib;

#[cfg(feature = "compiler")]
pub mod comprehension;
#[cfg(feature = "compiler")]
pub mod executable;
#[cfg(feature = "compiler")]
mod type_aliases;
#[cfg(feature = "compiler")]
use type_aliases::annotation_scope_error;
#[cfg(feature = "compiler")]
pub mod annotations;
#[cfg(feature = "compiler")]
pub mod async_generators;
#[cfg(feature = "compiler")]
pub mod code_flags;

#[cfg(feature = "compiler")]
mod compiler;
#[cfg(feature = "compiler")]
pub use compiler::*;
