//! CPython 3.14 uses Unicode 16. The locked normalization tables use Unicode 17.

use crate::StrOwner;
use crate::integer_text::newer_printable;
use crate::objects::Str;
use crate::objects::exceptions::{Error, Kind, Result, finish};
use imre_opt_normalization::{Form as Normal, IsNormalized};

#[derive(Clone, Copy)]
pub(crate) enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

impl Form {
    pub(crate) fn parse(form: &str) -> Result<Self> {
        match form {
            "NFC" => Ok(Self::Nfc),
            "NFD" => Ok(Self::Nfd),
            "NFKC" => Ok(Self::Nfkc),
            "NFKD" => Ok(Self::Nfkd),
            _ => Err(Error::new(Kind::ValueError, "invalid normalization form")),
        }
    }
}

/// Unicode 17 additions affecting normalization were unassigned starters in Unicode 16.
/// Keep each such scalar and normalize independently on either side of it.
fn normalize(text: &str, quick: IsNormalized, form: Normal) -> Result<Option<Str>> {
    let tables = super::normalization_tables()?;
    if quick == IsNormalized::Yes {
        return Ok(None);
    }
    let mut result = Str::default();
    let mut start = 0;
    for (end, marker) in text
        .match_indices(newer_printable)
        .chain([(text.len(), "")])
    {
        let mut failed = false;
        let mut push = |ch: char| {
            if failed || result.try_reserve(ch.len_utf8()).is_err() {
                failed = true;
            } else {
                result.push(ch);
            }
        };
        (tables.normalize)(form, &text[start..end], &mut push);
        marker.chars().for_each(&mut push);
        if failed {
            return Err(Error::allocation());
        }
        start = end + marker.len();
    }
    Ok(Some(result))
}

/// Return normalized text, or `None` when the original string can be reused.
pub(crate) fn normalize_unicode(form: &str, text: &str) -> Result<Option<Str>> {
    if text.is_empty() {
        // CPython returns empty strings before validating the form.
        return Ok(None);
    }
    // NUL has the same quick-check and combining properties as an unassigned scalar.
    let mut chars = text
        .chars()
        .map(|ch| if newer_printable(ch) { '\0' } else { ch });
    let form = match Form::parse(form)? {
        Form::Nfc => Normal::Nfc,
        Form::Nfd => Normal::Nfd,
        Form::Nfkc => Normal::Nfkc,
        Form::Nfkd => Normal::Nfkd,
    };
    let quick = (super::normalization_tables()?.quick)(form, &mut chars);
    normalize(text, quick, form)
}

/// # Safety
/// The caller roots the UTF-8 form and input until ownership of the result transfers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_unicode_normalize(form: *const Str, text: *const Str) -> *const Str {
    // SAFETY: both arguments are immutable, rooted strings.
    let normalized = unsafe { normalize_unicode((&*form).as_str(), (&*text).as_str()) };
    let result = normalized.and_then(|normalized| {
        if let Some(normalized) = normalized {
            crate::checked_owned_str(normalized)
        } else {
            // SAFETY: the original raw handle names the allocation containing the strong count.
            unsafe { StrOwner::increment_strong_count(text) };
            Ok(text)
        }
    });
    finish(result, std::ptr::null())
}
