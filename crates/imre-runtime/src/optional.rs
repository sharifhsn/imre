//! Optional runtime parts: large tables and code that most programs never use.
//!
//! Each part is its own crate exporting one `#[no_mangle]` static. On
//! WebAssembly the runtime refers to that static only weakly, so the linker
//! leaves the crate's archive member out unless the compiler forces the
//! symbol (`-Wl,--undefined=IMRE_OPT_*`) for a program that needs it; a missing part
//! reads as `None`. Native builds always link every part.

#[cfg(target_family = "wasm")]
macro_rules! weak {
    ($symbol:ident: $ty:ty) => {{
        // The part and the runtime are Rust built by one compiler, so the
        // static's Rust layout is shared even though it is not a C type.
        #[allow(improper_ctypes)]
        unsafe extern "C" {
            #[linkage = "extern_weak"]
            static $symbol: *const $ty;
        }
        // SAFETY: a weak reference reads as null when the part is not linked,
        // and otherwise points at the part's immutable static.
        unsafe { $symbol.as_ref() }
    }};
}

/// Shift JIS, EUC-JP and Big5 tables.
pub(crate) fn cjk() -> Option<&'static imre_opt_cjk::Tables> {
    #[cfg(target_family = "wasm")]
    return weak!(IMRE_OPT_CJK: imre_opt_cjk::Tables);
    #[cfg(not(target_family = "wasm"))]
    return Some(&imre_opt_cjk::IMRE_OPT_CJK);
}

/// The Unicode character-name database.
pub(crate) fn names() -> Option<&'static imre_opt_names::Names> {
    #[cfg(target_family = "wasm")]
    return weak!(IMRE_OPT_NAMES: imre_opt_names::Names);
    #[cfg(not(target_family = "wasm"))]
    return Some(&imre_opt_names::IMRE_OPT_NAMES);
}

/// Python parsing for traceback carets.
pub(crate) fn parser() -> Option<&'static imre_opt_parser::Parser> {
    #[cfg(target_family = "wasm")]
    return weak!(IMRE_OPT_PARSER: imre_opt_parser::Parser);
    #[cfg(not(target_family = "wasm"))]
    return Some(&imre_opt_parser::IMRE_OPT_PARSER);
}

/// Unicode normalization (unicodedata.normalize, IDNA nameprep).
pub(crate) fn normalization() -> Option<&'static imre_opt_normalization::Normalization> {
    #[cfg(target_family = "wasm")]
    return weak!(IMRE_OPT_NORMALIZATION: imre_opt_normalization::Normalization);
    #[cfg(not(target_family = "wasm"))]
    return Some(&imre_opt_normalization::IMRE_OPT_NORMALIZATION);
}
