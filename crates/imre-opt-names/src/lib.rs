//! The Unicode character-name database, for named escapes and `namereplace`.
//!
//! An optional runtime part: on WebAssembly the runtime reaches
//! `IMRE_OPT_NAMES` through a weak reference, so the database (about 840 KB,
//! 300 KB under brotli) is linked only when the compiler forces the symbol
//! for a program that needs Unicode names. Native builds reference it directly.

/// Entry points into the name database.
pub struct Names {
    /// The character's Unicode name, if it has one.
    pub name: fn(char) -> Option<String>,
    /// Resolve a Python named character escape.
    pub character: fn(&str) -> Option<char>,
}

fn name(ch: char) -> Option<String> {
    unicode_names2::name(ch).map(|name| name.to_string())
}

/// The symbol the runtime references (weakly on WebAssembly).
#[unsafe(no_mangle)]
pub static IMRE_OPT_NAMES: Names = Names {
    name,
    character: unicode_names2::character,
};
