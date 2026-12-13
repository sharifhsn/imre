//! The native built-in module inventory shared with the compiler.
use crate::Word;
use std::cell::OnceCell;

use super::{Error, OwnedWord, records::tuples::tuple_from_words, words::WordKind};
use crate::{Str, StrOwner};

use imre_ast::providers::BUILTIN_MODULES;

thread_local! {
    static TYPED_NAMES: OnceCell<OwnedWord> = const { OnceCell::new() };
}

fn typed_names() -> Result<OwnedWord, Error> {
    let mut words = Vec::new();
    words
        .try_reserve_exact(BUILTIN_MODULES.len())
        .map_err(|_| Error::allocation())?;
    for &name in BUILTIN_MODULES {
        let text = Str::try_new(name).map_err(|_| Error::allocation())?;
        let text = StrOwner::try_new(text).map_err(|_| Error::allocation())?;
        // SAFETY: the field takes the single string reference just allocated.
        words.push(unsafe {
            OwnedWord::from_owned(StrOwner::into_raw(text) as Word, WordKind::new(3))
        });
    }
    tuple_from_words(words.into_iter())
}

/// Transfer one owned reference to the built-in module tuple.
#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_builtin_module_names() -> *const Word {
    let result: Result<OwnedWord, Error> = TYPED_NAMES.with(|cache| {
        if let Some(names) = cache.get() {
            return Ok(names.clone());
        }
        let names = typed_names()?;
        Ok(cache.get_or_init(|| names).clone())
    });
    match result {
        Ok(names) => names.into_word() as *const Word,
        Err(error) => error.returning(std::ptr::null()),
    }
}
