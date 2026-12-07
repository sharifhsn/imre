//! The Unicode character-name database, for the `namereplace` error handler.
//!
//! An optional runtime part: on WebAssembly the runtime reaches
//! `IMRE_OPT_NAMES` through a weak reference, so the database (about 840 KB,
//! 300 KB under brotli) is linked only when the compiler forces the symbol
//! for a program that uses `namereplace`. Native builds reference it directly.

/// Entry points into the name database.
pub struct Names {
    /// The character's Unicode name, if it has one.
    pub name: fn(char) -> Option<String>,
}

fn name(ch: char) -> Option<String> {
    unicode_names2::name(ch).map(|name| name.to_string())
}

/// The symbol the runtime references (weakly on WebAssembly).
#[unsafe(no_mangle)]
pub static IMRE_OPT_NAMES: Names = Names { name };
