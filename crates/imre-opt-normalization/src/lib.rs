//! Unicode normalization, for `unicodedata.normalize` and IDNA nameprep.
//!
//! An optional runtime part: on WebAssembly the runtime reaches
//! `IMRE_OPT_NORMALIZATION` through a weak reference, so the normalization
//! tables (about 110 KB) are linked only when the compiler forces the symbol
//! for a program that may normalize text. Native builds reference it directly.

pub use unicode_normalization::IsNormalized;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char as chars;

/// NFC, NFD, NFKC, NFKD.
#[derive(Clone, Copy)]
pub enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

/// Entry points into the normalization tables.
pub struct Normalization {
    /// The quick check for `form` over these characters.
    pub quick: fn(Form, &mut dyn Iterator<Item = char>) -> IsNormalized,
    /// Emit the normalized characters of `text`.
    pub normalize: fn(Form, &str, &mut dyn FnMut(char)),
    pub combining_class: fn(char) -> u8,
    pub compose: fn(char, char) -> Option<char>,
    /// Emit the full canonical (or compatibility) decomposition.
    pub decompose: fn(char, bool, &mut dyn FnMut(char)),
}

fn quick(form: Form, input: &mut dyn Iterator<Item = char>) -> IsNormalized {
    match form {
        Form::Nfc => unicode_normalization::is_nfc_quick(input),
        Form::Nfd => unicode_normalization::is_nfd_quick(input),
        Form::Nfkc => unicode_normalization::is_nfkc_quick(input),
        Form::Nfkd => unicode_normalization::is_nfkd_quick(input),
    }
}

fn normalize(form: Form, text: &str, emit: &mut dyn FnMut(char)) {
    match form {
        Form::Nfc => text.nfc().for_each(emit),
        Form::Nfd => text.nfd().for_each(emit),
        Form::Nfkc => text.nfkc().for_each(emit),
        Form::Nfkd => text.nfkd().for_each(emit),
    }
}

fn decompose(ch: char, compatibility: bool, emit: &mut dyn FnMut(char)) {
    if compatibility {
        chars::decompose_compatible(ch, emit);
    } else {
        chars::decompose_canonical(ch, emit);
    }
}

/// The symbol the runtime references (weakly on WebAssembly).
#[unsafe(no_mangle)]
pub static IMRE_OPT_NORMALIZATION: Normalization = Normalization {
    quick,
    normalize,
    combining_class: chars::canonical_combining_class,
    compose: chars::compose,
    decompose,
};
