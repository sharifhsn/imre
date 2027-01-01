//! Fixed string patterns and immutable snapshots of participating capture spans.
use crate::Word;

use crate::{ObjectOwner, StrOwner};
mod captures;

use captures::AnchoredCaptures;
use imre_regex::{LiteralPattern, MatchProgress, flags};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use memchr::memmem::Finder;
use regex_automata::meta::{self, Regex};
use regex_automata::util::primitives::NonMaxUsize;
use regex_automata::{Anchored, Input, PatternID};
use regex_syntax::hir::{Hir, HirKind, literal::Extractor};

use super::{Error, Int, Kind, Object, Storage, StorageCell, Str, fail, finish, object};

enum Spelling {
    Text(StrOwner),
    Bytes(crate::BytesOwner),
}

pub(super) struct Pattern {
    spelling: Spelling,
    flags: i64,
    regex: Regex,
    cache: meta::Cache,
    full: FullPattern,
    slots: Vec<Option<NonMaxUsize>>,
    required: Vec<(Finder<'static>, Option<Vec<u8>>)>,
    anchored: Option<AnchoredCaptures>,
    suffix_slot: Option<usize>,
    named_groups: Vec<(usize, StrOwner)>,
    progress: MatchProgress,
    unconditional_empty: bool,
}

/// An end assertion participates in branch selection for fullmatch. Build
/// its matcher only for patterns whose callers actually need it.
enum FullPattern {
    Source(Box<str>),
    Compiled(Box<(Regex, meta::Cache)>),
}

/// Every match must contain this literal; branches and optional repetitions do
/// not supply one. In a concatenation any required literal is sufficient.
fn required_literal(hir: &Hir) -> Option<&[u8]> {
    match hir.kind() {
        HirKind::Literal(literal) => Some(&literal.0),
        HirKind::Capture(capture) => required_literal(&capture.sub),
        HirKind::Repetition(repeat) if repeat.min > 0 => required_literal(&repeat.sub),
        HirKind::Concat(parts) => parts
            .iter()
            .filter_map(required_literal)
            .max_by_key(|literal| literal.len()),
        _ => None,
    }
}

/// A match starting at the first byte must begin with this exact literal.
/// Zero-width conditions may constrain the position further.
fn leading_literal(hir: &Hir) -> Option<&[u8]> {
    match hir.kind() {
        HirKind::Literal(text) => Some(&text.0),
        HirKind::Capture(capture) => leading_literal(&capture.sub),
        HirKind::Concat(parts) => parts
            .iter()
            .find(|part| !matches!(part.kind(), HirKind::Empty | HirKind::Look(_)))
            .and_then(leading_literal),
        _ => None,
    }
}

impl Pattern {
    /// CPython 3.14 Modules/_sre/sre.c, pattern_repr. The 200-character
    /// precision applies to the quoted input, excluding flags and wrapper.
    pub(super) fn write_repr(&self, out: &mut super::values::ReprWriter<'_>) -> std::fmt::Result {
        use std::fmt::Write;
        out.write_str("re.compile(")?;
        let start = out.0.len();
        let mut bits = self.flags;
        match &self.spelling {
            Spelling::Bytes(data) => super::bytes::write_quoted_repr(out, data)?,
            Spelling::Text(text) => {
                super::exceptions::write_quoted_repr(text, out)?;
                if bits & (flags::LOCALE | flags::UNICODE | flags::ASCII) == flags::UNICODE {
                    bits &= !flags::UNICODE;
                }
            }
        }
        if let Some((cut, _)) = out.0[start..].char_indices().nth(200) {
            out.0.truncate(start + cut);
        }
        if bits != 0 {
            let mut separator = ", ";
            for (bit, name) in [
                (flags::IGNORECASE, "re.IGNORECASE"),
                (flags::LOCALE, "re.LOCALE"),
                (flags::MULTILINE, "re.MULTILINE"),
                (flags::DOTALL, "re.DOTALL"),
                (flags::UNICODE, "re.UNICODE"),
                (flags::VERBOSE, "re.VERBOSE"),
                (flags::DEBUG, "re.DEBUG"),
                (flags::ASCII, "re.ASCII"),
            ] {
                if bits & bit != 0 {
                    out.write_str(separator)?;
                    out.write_str(name)?;
                    separator = "|";
                    bits &= !bit;
                }
            }
            if bits != 0 {
                write!(out, "{separator}{bits:#x}")?;
            }
        }
        out.write_char(')')
    }

    #[cfg(test)]
    fn new(source: &str) -> Self {
        Self::from_literal(LiteralPattern {
            bytes: false,
            supplied_flags: 0,
            verbose: false,
            source,
            spelling: source.as_bytes(),
        })
    }

    fn from_literal(literal: LiteralPattern<'_>) -> Self {
        let multiline = i64::from(literal.supplied_flags) & flags::MULTILINE != 0;
        let hir = imre_regex::fixed_hir(literal.source, literal.bytes, multiline)
            .expect("validated fixed regex");
        let regex = imre_regex::build_engine(&hir, literal.bytes).expect("validated fixed regex");
        Self::from_engine(literal, hir, regex)
    }

    fn from_engine(literal: LiteralPattern<'_>, hir: Hir, regex: Regex) -> Self {
        let spelling = if literal.bytes {
            Spelling::Bytes(super::bytes::copied_bytes(literal.spelling))
        } else {
            Spelling::Text(super::text::owned_string(
                str::from_utf8(literal.spelling).expect("text regex spelling"),
            ))
        };
        let mut flags = i64::from(literal.supplied_flags);
        if literal.verbose {
            flags |= flags::VERBOSE;
        }
        if !literal.bytes && flags & flags::ASCII == 0 {
            flags |= flags::UNICODE;
        }
        let text = !literal.bytes;
        let cache = regex.create_cache();
        let slots = vec![None; regex.group_info().slot_len()];
        let prefixes = Extractor::new().extract(&hir);
        let first = prefixes
            .longest_common_prefix()
            .and_then(|s| s.first().copied())
            .filter(u8::is_ascii);
        let anchored = if text && (first.is_some() || hir.properties().explicit_captures_len() != 0)
        {
            AnchoredCaptures::new(&hir, first)
        } else {
            None
        };
        // At least one branch's mandatory substring must exist. An unguarded
        // branch disables the shortcut, as does an unusually wide alternation.
        let branches = match hir.kind() {
            HirKind::Alternation(branches) => branches.as_slice(),
            _ => std::slice::from_ref(&hir),
        };
        let required = branches
            .iter()
            // Translation uses impossible alternatives to preserve Python's branch
            // priority. They cannot produce a match, even on the empty string.
            .filter(|branch| !matches!(branch.kind(), HirKind::Class(class) if class.is_empty()))
            .enumerate()
            .map(|(index, branch)| {
                if index == 4 {
                    return None;
                }
                required_literal(branch)
                    .filter(|s| !s.is_empty() && !(s.len() == 1 && Some(s[0]) == first))
                    .map(|s| {
                        (
                            Finder::new(s).into_owned(),
                            leading_literal(branch).map(<[u8]>::to_vec),
                        )
                    })
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        let suffix_slot = regex
            .group_info()
            .to_index(PatternID::ZERO, imre_regex::HIDDEN_SUFFIX)
            .map(|index| index * 2);
        let named_groups = regex
            .group_info()
            .pattern_names(PatternID::ZERO)
            .enumerate()
            .filter_map(|(index, name)| {
                name.filter(|_| suffix_slot != Some(index * 2))
                    .map(|name| (index, StrOwner::new(Str::new(name))))
            })
            .collect();
        Self {
            spelling,
            flags,
            regex,
            cache,
            full: FullPattern::Source(literal.source.into()),
            slots,
            anchored,
            required,
            suffix_slot,
            named_groups,
            progress: imre_regex::match_progress(&hir),
            unconditional_empty: hir.properties().maximum_len() == Some(0)
                && hir.properties().look_set().is_empty(),
        }
    }

    /// A terminal dollar or positive lookahead may inspect text
    /// beyond the Python-visible end. Resume matching at that end.
    fn restore_match_end(&mut self) {
        if let Some(slot) = self.suffix_slot
            && let Some(end) = self.slots[slot]
            && self.slots[1] != Some(end)
        {
            // A final dollar can be inside captures. Only their closing
            // offsets may cross the boundary into the hidden newline.
            for close in self.slots[1..slot].iter_mut().step_by(2) {
                if *close > Some(end) {
                    *close = Some(end);
                }
            }
        }
    }

    /// A scan step returns the previous byte offset for positioned iterators.
    /// None exhausts the scan. The one state outside 0..=len represents a
    /// retry on the last LF, so ordinary iterators still use a single word.
    fn scan(&mut self, text: &str, next: &mut Option<NonMaxUsize>) -> Result<Option<usize>, Error> {
        let Some(position) = next.take() else {
            return Ok(None);
        };
        let mut offset = position.get();
        let retry = offset == text.len() + 1;
        if retry {
            offset = text.len() - 1;
        }
        // Python allows a non-empty alternative after an empty match at
        // the same offset. With one byte left that is exactly fullmatch.
        // Otherwise resume at EOF, leaving the LF in the unmatched gap.
        if !(retry && self.full_match(text.as_bytes(), offset)?) {
            let start = if retry { text.len() } else { offset };
            let input = Input::new(text).span(start..text.len());
            if self
                .regex
                .search_slots_with(&mut self.cache, &input, &mut self.slots)
                .is_none()
            {
                return Ok(None);
            }
        }
        self.restore_match_end();
        let start = self.slots[0].unwrap();
        let end = self.slots[1].unwrap();
        if end > start {
            if end.get() < text.len() || self.progress == MatchProgress::Terminal {
                *next = Some(end);
            }
        } else if end == start && self.progress == MatchProgress::Terminal {
            if end.get() != text.len() {
                if retry || &text.as_bytes()[end.get()..] != b"\n" {
                    return Err(Self::no_progress());
                }
                *next = NonMaxUsize::new(text.len() + 1);
            }
        } else {
            return Err(Self::no_progress());
        }
        Ok(Some(offset))
    }

    fn no_progress() -> Error {
        Error::new(Kind::RuntimeError, "native regex iteration did not advance")
    }

    /// Expand literal runs and captures using the same scan as finditer.
    fn substitute(
        &mut self,
        text: &str,
        template: &[u8],
    ) -> Result<(Option<String>, usize), Error> {
        let mut result = Substitution::new(text, template);
        let mut next = NonMaxUsize::new(0);
        while self.scan(text, &mut next)?.is_some() {
            result.replace(
                self.slots[0].unwrap().get(),
                self.slots[1].unwrap().get(),
                &self.slots,
            )?;
        }
        result.finish()
    }

    fn could_match(&self, text: &[u8], at_start: bool) -> bool {
        self.required.is_empty()
            || self
                .required
                .iter()
                .any(|(literal, prefix)| match (at_start, prefix) {
                    (true, Some(prefix)) => text.starts_with(prefix),
                    _ => literal.find(text).is_some(),
                })
    }

    /// The start is already known for match(). A single bounded capture pass
    /// avoids rediscovering the match boundaries before extracting its groups.
    fn match_start(&mut self, text: &[u8]) -> bool {
        if !self.could_match(text, true) {
            return false;
        }
        let input = Input::new(text).anchored(Anchored::Yes);
        if let Some(bounded) = &mut self.anchored
            && let Ok(found) = bounded.search(&input, &mut self.slots)
        {
            return found.is_some();
        }
        self.regex
            .search_slots_with(&mut self.cache, &input, &mut self.slots)
            .is_some()
    }

    /// Keep the left context visible to anchors and boundary assertions.
    /// The caller already truncated the right context at Python's endpos.
    fn search_from(&mut self, text: &[u8], start: usize, anchored: bool) -> bool {
        if start == 0 {
            return if anchored {
                self.match_start(text)
            } else {
                self.search(text)
            };
        }
        let input = Input::new(text)
            .span(start..text.len())
            .anchored(if anchored {
                Anchored::Yes
            } else {
                Anchored::No
            });
        self.regex
            .search_slots_with(&mut self.cache, &input, &mut self.slots)
            .is_some()
    }

    fn full_match(&mut self, text: &[u8], start: usize) -> Result<bool, Error> {
        // The first anchored match already settles both a miss and a complete
        // hit. A shorter hit may hide a later branch that consumes everything.
        if matches!(self.full, FullPattern::Source(_)) {
            if !self.search_from(text, start, true) {
                return Ok(false);
            }
            if self.slots[1].unwrap().get() == text.len()
                && self.suffix_slot.is_none_or(|i| self.slots[i].is_none())
            {
                return Ok(true);
            }
        }
        if let FullPattern::Source(source) = &self.full {
            let bytes = matches!(self.spelling, Spelling::Bytes(_));
            // '$' may succeed before a final newline in search or match.
            // In a full match that newline must be consumed by the pattern.
            // The sentinel can also occur just inside the last group.
            // Preserve its position without consuming a hidden newline.
            let full;
            let source = if self.suffix_slot.is_some() {
                full = source.replace(imre_regex::FINAL_NEWLINE_ANCHOR, r"\z");
                full.as_str()
            } else {
                source.as_ref()
            };
            let unsupported = |reason| {
                Error::new(
                    Kind::NotImplementedError,
                    format!("unsupported native fullmatch pattern: {reason}"),
                )
            };
            let hir = imre_regex::fixed_hir(source, bytes, self.flags & flags::MULTILINE != 0)
                .map_err(unsupported)?;
            // Full matching constrains the *visible* prefix. A lazy
            // prefix may have to retry until the absolute-end branch
            // succeeds. Appending the anchor after the consumed suffix
            // would incorrectly accept a match that ends too early.
            let end = Hir::look(regex_syntax::hir::Look::End);
            let hir = if let HirKind::Concat(parts) = hir.kind()
                && matches!(parts.last().map(Hir::kind), Some(HirKind::Capture(group))
                    if group.name.as_deref() == Some(imre_regex::HIDDEN_SUFFIX))
            {
                let HirKind::Concat(mut parts) = hir.into_kind() else {
                    unreachable!()
                };
                parts.insert(parts.len() - 1, end);
                Hir::concat(parts)
            } else {
                Hir::concat(vec![hir, end])
            };
            let regex = Regex::builder()
                .configure(Regex::config().utf8_empty(!bytes))
                .build_from_hir(&hir)
                .map_err(|error| unsupported(error.to_string()))?;
            let cache = regex.create_cache();
            self.full = FullPattern::Compiled(Box::new((regex, cache)));
        }
        let FullPattern::Compiled(engine) = &mut self.full else {
            unreachable!()
        };
        // A previous search may have populated the hidden suffix slot.
        if let Some(slot) = self.suffix_slot {
            self.slots[slot] = None;
        }
        let input = Input::new(text)
            .span(start..text.len())
            .anchored(Anchored::Yes);
        Ok(engine
            .0
            .search_slots_with(&mut engine.1, &input, &mut self.slots)
            .is_some())
    }

    /// Exclude the synthetic suffix from Python's capture groups.
    fn visible_spans<const POSITIONED: bool>(
        &mut self,
        text_len: usize,
        char_start: usize,
    ) -> Spans {
        self.restore_match_end();
        let visible = self.suffix_slot.unwrap_or(self.slots.len());
        Spans::new::<POSITIONED>(&self.slots[..visible], text_len, char_start)
    }

    fn search(&mut self, bytes: &[u8]) -> bool {
        if !self.could_match(bytes, false) {
            return false;
        }
        let mut start = 0;
        if let Some(prefix) = &mut self.anchored
            && let Some(first) = prefix.first
        {
            let Some(at) = memchr::memchr(first, bytes) else {
                return false;
            };
            let input = Input::new(bytes)
                .span(at..bytes.len())
                .anchored(Anchored::Yes);
            // One anchored attempt avoids the general engine's forward/reverse
            // search on hits. A size-limit error or further candidates fall back
            // to one unanchored search, which preserves the worst-case time bound.
            match prefix.search(&input, &mut self.slots) {
                Ok(Some(_)) => return true,
                Ok(None) => {
                    let Some(next) = memchr::memchr(first, &bytes[at + 1..]) else {
                        return false;
                    };
                    start = at + 1 + next;
                }
                Err(_) => start = at,
            }
        }
        self.regex
            .search_slots_with(
                &mut self.cache,
                &Input::new(bytes).span(start..bytes.len()),
                &mut self.slots,
            )
            .is_some()
    }
}

pub(super) struct Match<T = StrOwner> {
    pattern: crate::ObjectOwner,
    text: T,
    spans: Spans,
}

// Directly storing short capture snapshots must fit an existing Object payload.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Match>() <= size_of::<super::mappings::MappingIterator>());
// With 32-bit pointers the inline spans outweigh the iterator's fields (32 vs
// 20 bytes), but a Match still fits the payload: object storage stays 48
// bytes, the same as on 64-bit targets.
#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<Match>() <= 32 && size_of::<super::Storage>() == 48);

pub(super) enum Spans {
    Short {
        len: u8,
        slots: [u16; 10],
        // An odd length counts the iterator's character position as well as the paired slots.
        position: Cell<u16>,
    },
    // Iterator matches append their character position after the paired capture slots.
    Long(Box<[Option<NonMaxUsize>]>),
}

impl Spans {
    fn new<const POSITIONED: bool>(
        slots: &[Option<NonMaxUsize>],
        text_len: usize,
        char_start: usize,
    ) -> Self {
        if slots.len() <= 10 && text_len < usize::from(u16::MAX) {
            let mut short = [u16::MAX; 10];
            for (dst, slot) in short.iter_mut().zip(slots) {
                *dst = slot.map_or(u16::MAX, |s| s.get() as u16);
            }
            Self::Short {
                len: slots.len() as u8 + u8::from(POSITIONED),
                slots: short,
                position: Cell::new(char_start as u16),
            }
        } else if POSITIONED {
            let mut snapshot = Vec::with_capacity(slots.len() + 1);
            snapshot.extend_from_slice(slots);
            snapshot.push(NonMaxUsize::new(char_start));
            Self::Long(snapshot.into_boxed_slice())
        } else {
            Self::Long(slots.into())
        }
    }

    /// Outer None is an unknown index. Inner None is a known unmatched group.
    fn get(&self, index: usize) -> Option<Option<(usize, usize)>> {
        let at = index.checked_mul(2)?;
        match self {
            Self::Short { len, slots, .. } => {
                if index >= usize::from(*len / 2) {
                    return None;
                }
                Some(
                    (slots[at] != u16::MAX)
                        .then(|| (usize::from(slots[at]), usize::from(slots[at + 1]))),
                )
            }
            Self::Long(slots) => {
                let [first, last] = *slots.as_chunks::<2>().0.get(index)?;
                Some(first.zip(last).map(|(a, b)| (a.get(), b.get())))
            }
        }
    }

    /// Convert engine offsets from a forward scanner's character position.
    /// A standalone short match tracks the ASCII prefix across repeated bounds.
    fn char_offset(&self, text: &str, byte: usize) -> usize {
        if let Self::Short { len, position, .. } = self
            && len & 1 == 0
        {
            let seen = position.get();
            if seen != u16::MAX {
                if byte <= usize::from(seen) {
                    return byte;
                }
                if text.as_bytes()[usize::from(seen)..byte].is_ascii() {
                    position.set(byte as u16);
                    return byte;
                }
                position.set(u16::MAX);
            }
        }
        let char_start = match self {
            Self::Short { len, position, .. } if len & 1 != 0 => Some(usize::from(position.get())),
            Self::Long(slots) if slots.len() & 1 != 0 => {
                slots.last().copied().flatten().map(NonMaxUsize::get)
            }
            _ => None,
        };
        if let Some(index) = char_start {
            let (start, _) = self.get(0).flatten().expect("a match owns group zero");
            if byte >= start {
                return index + text[start..byte].chars().count();
            }
            return index - text[byte..start].chars().count();
        }
        text[..byte].chars().count()
    }
}

fn handle(storage: Storage) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(storage))))
}

/// Materialize the compiler's validated regex using the original Python spelling.
///
/// # Safety
/// The static buffer must encode one complete checked LiteralPattern.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_literal(data: *const u8, len: Word) -> *const Object {
    // SAFETY: the compiler emits initialized static bytes of this length.
    let data = unsafe { std::slice::from_raw_parts(data, crate::usize_of(len)) };
    let literal = LiteralPattern::decode(data).expect("validated fixed regex literal");
    handle(Storage::RegexPattern(Box::new(Pattern::from_literal(
        literal,
    ))))
}

/// Escape exactly the ASCII characters special to Python regexes, including
/// in a character class and in VERBOSE mode. UTF-8 and arbitrary bytes pass through.
///
/// # Safety
/// The caller roots a str or bytes operand of the indicated kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_escape(value: *const c_void, bytes: u32) -> *const c_void {
    // SAFETY: the compiler supplies the operand's storage tag.
    let input: &[u8] = unsafe {
        if bytes != 0 {
            &*value.cast::<crate::Bytes>()
        } else {
            (&*value.cast::<Str>()).as_bytes()
        }
    };
    let mut output = Vec::with_capacity(input.len());
    for &b in input {
        if matches!(
            b,
            b'(' | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'?'
                | b'*'
                | b'+'
                | b'-'
                | b'|'
                | b'^'
                | b'$'
                | b'\\'
                | b'.'
                | b'&'
                | b'~'
                | b'#'
                | b' '
                | b'\t'..=b'\r'
        ) {
            output.push(b'\\');
        }
        output.push(b);
    }
    if bytes != 0 {
        crate::BytesOwner::into_raw(super::bytes::copied_bytes(&output)).cast()
    } else {
        let output = String::from_utf8(output).expect("ASCII escaping preserves UTF-8");
        StrOwner::into_raw(StrOwner::new(Str::from(output))).cast()
    }
}

/// Emit the match spans or the gaps before, between and after them.
fn collect_runs(
    len: usize,
    kind: u32,
    split: bool,
    runs: impl Iterator<Item = std::ops::Range<usize>>,
    mut push: impl FnMut(&mut super::Words, std::ops::Range<usize>),
) -> *const Object {
    let mut parts = super::Words::new(kind);
    let mut cursor = 0;
    for span in runs {
        if split {
            push(&mut parts, cursor..span.start);
            cursor = span.end;
        } else {
            push(&mut parts, span);
        }
    }
    if split {
        push(&mut parts, cursor..len);
    }
    crate::ObjectOwner::into_raw(parts.into_object())
}

/// Test a full match of one repeated ASCII class without constructing a match object.
///
/// # Safety
/// The caller roots the string and a table with zero entries for bytes 128..=255.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_ascii_fullmatch(
    text: *const Str,
    members: *const [u8; 256],
    min: Word,
    max: Word,
) -> bool {
    // SAFETY: both operands stay live throughout the scan.
    let (text, members) = unsafe { (&*text, &*members) };
    // Every accepted character takes one UTF-8 byte.
    (min..=max).contains(&(text.len() as Word))
        && text.bytes().all(|b| members[usize::from(b)] != 0)
}

/// Collect a greedy class whose membership is uniform for all non-ASCII scalars.
///
/// # Safety
/// The caller roots the subject and supplies a 256-byte membership table
/// with the same value for every non-ASCII byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_collect_runs(
    value: *const Str,
    members: *const [u8; 256],
    split: u32,
) -> *const Object {
    // SAFETY: the caller owns the subject and the compiler emits all 256 entries.
    let (source, members) = unsafe {
        (
            std::mem::ManuallyDrop::new(StrOwner::from_raw(value)),
            &*members,
        )
    };
    let runs = byte_runs(source.as_bytes(), members);
    collect_runs(source.len(), 3, split != 0, runs, |parts, span| {
        super::text::push_part(parts, &source, &source[span]);
    })
}

fn byte_runs<'a>(
    bytes: &'a [u8],
    members: &'a [u8; 256],
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    let mut runs = imre_regex::ByteRuns::new(members, bytes.len());
    std::iter::from_fn(move || runs.next(bytes))
}

/// Collect binary regex matches or split fields into an owned list of bytes.
///
/// # Safety
/// The caller roots the bytes subject and supplies its 256-entry membership table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_collect_bytes_runs(
    value: *const crate::Bytes,
    members: *const [u8; 256],
    split: u32,
) -> *const Object {
    // SAFETY: both pointers remain live for the whole call.
    let (source, members) = unsafe {
        (
            std::mem::ManuallyDrop::new(crate::BytesOwner::from_raw(value)),
            &*members,
        )
    };
    collect_byte_fields(&source, split != 0, byte_runs(&source, members))
}

fn collect_byte_fields(
    source: &crate::BytesOwner,
    split: bool,
    runs: impl Iterator<Item = std::ops::Range<usize>>,
) -> *const Object {
    collect_runs(source.len(), 8, split, runs, |parts, span| {
        parts
            .values
            .try_reserve(1)
            .unwrap_or_else(|_| fail("MemoryError", "sequence allocation failed"));
        let field = &source[span];
        let bytes = if field.len() == source.len() {
            crate::BytesOwner::clone(source)
        } else {
            super::bytes::copied_bytes(field)
        };
        parts
            .values
            .push(crate::BytesOwner::into_raw(bytes) as Word);
    })
}

#[derive(Clone, Copy)]
struct CaptureAtom<'a> {
    run: bool,
    captured: bool,
    data: &'a [u8],
}

impl CaptureAtom<'_> {
    fn match_len(self, text: &[u8]) -> usize {
        if self.run {
            text.iter()
                .position(|&byte| self.data[usize::from(byte)] == 0)
                .unwrap_or(text.len())
        } else if text.starts_with(self.data) {
            self.data.len()
        } else {
            0
        }
    }

    fn find(self, text: &[u8]) -> Option<std::ops::Range<usize>> {
        let start = if self.run {
            text.iter().position(|&b| self.data[usize::from(b)] != 0)?
        } else {
            memchr::memmem::find(text, self.data)?
        };
        Some(start..start + self.match_len(&text[start..]))
    }
}

fn capture_atoms(mut program: &[u8]) -> impl Iterator<Item = CaptureAtom<'_>> + Clone {
    std::iter::from_fn(move || {
        let (&flags, rest) = program.split_first()?;
        let (len, rest) = rest.split_first_chunk::<2>().unwrap();
        let (data, next) = rest.split_at(usize::from(u16::from_le_bytes(*len)));
        program = next;
        Some(CaptureAtom {
            run: flags & 1 != 0,
            captured: flags & 2 != 0,
            data,
        })
    })
}

fn collect_rows(
    text: &[u8],
    program: &[u8],
    layout: &super::records::RecordDescriptor,
    field: impl Fn(std::ops::Range<usize>) -> Word,
) -> *const Object {
    let mut atoms = capture_atoms(program);
    let first = atoms.next().unwrap();
    let mut spans = Vec::with_capacity(layout.len());
    let mut batch = super::records::RecordBatch::new(layout);
    let mut rows = super::Words::new(6);
    let mut search = 0;
    'search: while let Some(span) = first.find(&text[search..]) {
        let start = search + span.start;
        let mut end = search + span.end;
        // Every later start in this class run reaches the same suffix. A
        // literal can overlap another occurrence, so retry one byte later.
        search = if first.run { end } else { start + 1 };
        spans.clear();
        if first.captured {
            spans.push(start..end);
        }
        for atom in atoms.clone() {
            let len = atom.match_len(&text[end..]);
            if len == 0 {
                continue 'search;
            }
            if atom.captured {
                spans.push(end..end + len);
            }
            end += len;
        }
        search = end;
        debug_assert_eq!(spans.len(), layout.len());
        rows.values
            .try_reserve(1)
            .unwrap_or_else(|_| fail("MemoryError", "sequence allocation failed"));
        // SAFETY: the compiler emits a static tuple descriptor with one owned
        // field per capture. Each record owner keeps its allocation alive.
        let row = unsafe {
            match &mut batch {
                Some(batch) => batch.allocate(),
                None => super::records::imre_record_new(layout),
            }
        };
        for (index, span) in spans.drain(..).enumerate() {
            // SAFETY: every compulsory capture fills one distinct field of the
            // descriptor's string or bytes kind before publishing the tuple.
            unsafe { row.add(index).write(field(span)) };
        }
        rows.values.push(row as Word);
    }
    crate::ObjectOwner::into_raw(rows.into_object())
}

/// Collect the compulsory fields of an unambiguous concatenation.
///
/// # Safety
/// The compiler supplies the capture program and a static tuple descriptor
/// with the matching field kinds. The caller roots the indicated subject.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_collect_rows(
    value: *const std::ffi::c_void,
    program: *const u8,
    len: Word,
    layout: *const super::records::RecordDescriptor,
    bytes: u32,
) -> *const Object {
    // SAFETY: these pointers and lengths come from immutable compiler metadata.
    let (program, layout) = unsafe {
        (
            std::slice::from_raw_parts(program, crate::usize_of(len)),
            &*layout,
        )
    };
    if bytes != 0 {
        // SAFETY: the bytes flag identifies a rooted bytes owner.
        let source =
            unsafe { std::mem::ManuallyDrop::new(crate::BytesOwner::from_raw(value.cast())) };
        collect_rows(&source, program, layout, |span| {
            crate::BytesOwner::into_raw(super::bytes::copied_bytes(&source[span])) as Word
        })
    } else {
        // SAFETY: the clear flag identifies a rooted string owner.
        let source = unsafe { std::mem::ManuallyDrop::new(StrOwner::from_raw(value.cast())) };
        collect_rows(source.as_bytes(), program, layout, |span| {
            StrOwner::into_raw(super::text::owned_string(&source[span])) as Word
        })
    }
}

/// Search the ordered literal payload for the next leftmost, nonempty match.
fn literal_ranges<'a>(
    text: &'a [u8],
    program: &'a [u8],
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    let (heads, rest) = program.split_at(4);
    let (offsets, entries) = rest.split_at(257 * 2);
    let (offsets, _) = offsets.as_chunks::<2>();
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let tail = &text[at..];
            at += match heads[0] {
                1 => memchr::memchr(heads[1], tail),
                2 => memchr::memchr2(heads[1], heads[2], tail),
                3 => memchr::memchr3(heads[1], heads[2], heads[3], tail),
                _ => tail
                    .iter()
                    .position(|&b| offsets[usize::from(b)] != offsets[usize::from(b) + 1]),
            }?;
            let group = usize::from(text[at]);
            let start = usize::from(u16::from_le_bytes(offsets[group]));
            let end = usize::from(u16::from_le_bytes(offsets[group + 1]));
            let mut candidates = &entries[start..end];
            while let Some((&len, rest)) = candidates.split_first() {
                let (literal, next) = rest.split_at(usize::from(len));
                if text[at..].starts_with(literal) {
                    let start = at;
                    at += literal.len();
                    return Some(start..at);
                }
                candidates = next;
            }
            at += 1;
        }
    })
}

/// Collect matches of complete ordered literals or the fields between matches.
///
/// # Safety
/// The compiler supplies the complete immutable literal program. The caller
/// roots a bytes owner when bit one of `flags` is set, otherwise a string owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_collect_literals(
    value: *const std::ffi::c_void,
    program: *const u8,
    len: Word,
    flags: u32,
) -> *const Object {
    // SAFETY: the compiler supplies the matching constant address and length.
    let program = unsafe { std::slice::from_raw_parts(program, crate::usize_of(len)) };
    let split = flags & 1 != 0;
    if flags & 2 != 0 {
        // SAFETY: the bytes flag identifies a rooted bytes owner.
        let source =
            unsafe { std::mem::ManuallyDrop::new(crate::BytesOwner::from_raw(value.cast())) };
        collect_byte_fields(&source, split, literal_ranges(&source, program))
    } else {
        // SAFETY: a clear bytes flag identifies a rooted string owner.
        let source = unsafe { std::mem::ManuallyDrop::new(StrOwner::from_raw(value.cast())) };
        collect_runs(
            source.len(),
            3,
            split,
            literal_ranges(source.as_bytes(), program),
            |parts, span| {
                super::text::push_part(parts, &source, &source[span]);
            },
        )
    }
}

/// Collect a greedy Unicode class using sorted membership change points.
///
/// # Safety
/// The caller roots the subject and supplies the complete immutable program
/// from imre_regex::run_class, including its first 256 byte entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_collect_unicode_runs(
    value: *const Str,
    class: *const u8,
    len: Word,
    split: u32,
) -> *const Object {
    // SAFETY: the caller owns the subject and the compiler supplies the program length.
    let (source, class) = unsafe {
        (
            std::mem::ManuallyDrop::new(StrOwner::from_raw(value)),
            std::slice::from_raw_parts(class, crate::usize_of(len)),
        )
    };
    let (members, ranges) = class.split_at(256);
    let (bounds, _) = ranges.as_chunks::<4>();
    let member = |ch: char| {
        if ch.is_ascii() {
            members[ch as usize] != 0
        } else {
            bounds.partition_point(|bound| u32::from_le_bytes(*bound) <= ch as u32) % 2 == 1
        }
    };
    let mut chars = source.char_indices();
    let runs = std::iter::from_fn(|| {
        let (start, _) = chars.find(|&(_, ch)| member(ch))?;
        let end = chars
            .find(|&(_, ch)| !member(ch))
            .map_or(source.len(), |(i, _)| i);
        Some(start..end)
    });
    collect_runs(source.len(), 3, split != 0, runs, |parts, span| {
        super::text::push_part(parts, &source, &source[span]);
    })
}

/// Return the original Python spelling even when the native engine expanded an escape.
///
/// # Safety
/// `pattern` must be a rooted compiled pattern.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_spelling(pattern: *const Object) -> *const c_void {
    // SAFETY: the caller roots the pattern; the result owns the declared string or bytes.
    unsafe {
        object(pattern).0.with(|storage| {
            let Storage::RegexPattern(pattern) = storage else {
                unreachable!()
            };
            match &pattern.spelling {
                Spelling::Text(text) => StrOwner::into_raw(text.clone()).cast(),
                Spelling::Bytes(bytes) => crate::BytesOwner::into_raw(bytes.clone()).cast(),
            }
        })
    }
}

/// Read the effective Python flags of a compiled pattern.
///
/// # Safety
/// The caller roots a compiled text or bytes pattern.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_flags(pattern: *const Object) -> Word {
    // SAFETY: reading immutable flags cannot reenter the borrowed pattern.
    unsafe {
        object(pattern).0.with(|storage| {
            let Storage::RegexPattern(pattern) = storage else {
                unreachable!()
            };
            Int::small(pattern.flags)
                .expect("checked regex flag bits")
                .into_raw()
        })
    }
}

fn dynamic_pattern(spelling: &str, verbose: bool) -> Result<ObjectOwner, String> {
    build_pattern(
        spelling,
        spelling.as_bytes(),
        false,
        if verbose { flags::VERBOSE as u16 } else { 0 },
    )
}

fn build_pattern(
    source: &str,
    spelling: &[u8],
    bytes: bool,
    supplied_flags: u16,
) -> Result<ObjectOwner, String> {
    let bits = i64::from(supplied_flags);
    let alphabet = if bytes {
        imre_regex::Alphabet::Bytes
    } else {
        imre_regex::Alphabet::text(bits)
    };
    let (checked, hir, engine) = imre_regex::compile_pattern_with_line_mode(
        source,
        bits & flags::VERBOSE != 0,
        alphabet,
        bits & flags::DOTALL != 0,
        !bytes,
        bits & flags::MULTILINE != 0,
    )?;
    let literal = LiteralPattern {
        bytes,
        supplied_flags,
        verbose: checked.verbose,
        source: &checked.source,
        spelling,
    };
    let compiled = Pattern::from_engine(literal, hir, engine);
    Ok(ObjectOwner::new(Object(StorageCell::new(
        Storage::RegexPattern(Box::new(compiled)),
    ))))
}

/// Compile a checked text/bytes operand without materializing a second
/// engine. A dynamically selected pattern has no static group layout.
///
/// # Safety
/// The caller roots the indicated spelling and validates the flag mask.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_compile(
    value: *const c_void,
    bytes: u32,
    bits: u32,
) -> *const Object {
    let supplied = u16::try_from(bits).expect("checked regex flag bits");
    let compiled = if bytes != 0 {
        // SAFETY: a rooted bytes object as selected by the compiler.
        let data = unsafe { &*value.cast::<crate::Bytes>() };
        build_pattern(&imre_regex::byte_pattern(data), data, true, supplied)
    } else {
        // SAFETY: a rooted text object as selected by the compiler.
        let text = unsafe { &*value.cast::<Str>() };
        build_pattern(text, text.as_bytes(), false, supplied)
    };
    match compiled {
        Ok(pattern) => ObjectOwner::into_raw(pattern),
        Err(reason) => {
            // A feature outside the engine's subset is not evidence that
            // Python rejects the pattern. Only definite syntax errors can
            // enter a handler for re.PatternError.
            let kind = if matches!(
                reason.as_str(),
                "nothing to repeat"
                    | "multiple repeat"
                    | "unbalanced parenthesis"
                    | "unclosed regex character class"
                    | "incomplete regex escape"
                    | "missing ), unterminated comment"
                    | "global flags not at the start of the expression"
            ) || reason.starts_with("bad escape ")
                || reason.starts_with("bad character range ")
                || reason.ends_with("error: unclosed group")
            {
                Kind::PatternError
            } else {
                Kind::NotImplementedError
            };
            Error::new(kind, reason).raise();
            ptr::null()
        }
    }
}

/// Compile an exception assertion's runtime string with the same translator as
/// fixed literals. Never reinterpret an unsupported pattern as literal text.
///
/// # Safety
/// `spelling` must point to a rooted Python string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_unittest_compile_pattern(spelling: *const Str) -> *const Object {
    // SAFETY: the caller retains its string for this call.
    let spelling = unsafe { &*spelling };
    match dynamic_pattern(spelling, false) {
        Ok(pattern) => ObjectOwner::into_raw(pattern),
        Err(reason) => {
            Error::new(
                Kind::NotImplementedError,
                format!("unsupported native exception regex: {reason}"),
            )
            .raise();
            ptr::null()
        }
    }
}

/// Compile a Python pattern supplied at runtime, then search for a match.
///
/// # Safety
/// The caller roots both Python strings until the match snapshot has been produced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_search_text(
    spelling: *const Str,
    text: *const Str,
    anchored: bool,
    verbose: bool,
) -> *const Object {
    // SAFETY: the caller retains the string for the full call.
    let spelling = unsafe { &*spelling };
    let pattern = match dynamic_pattern(spelling, verbose) {
        Ok(pattern) => pattern,
        Err(reason) => {
            Error::new(
                Kind::NotImplementedError,
                format!("unsupported native regex: {reason}"),
            )
            .raise();
            return ptr::null();
        }
    };
    // SAFETY: the local owner and caller respectively root the pattern and text.
    unsafe {
        imre_regex_execute(
            crate::ObjectOwner::as_ptr(&pattern),
            text.cast(),
            0,
            u32::from(anchored),
        )
    }
}

/// Both engine matches and escaped literals use the same checked template
/// and retain the original subject if nothing matched.
struct Substitution<'a> {
    text: &'a str,
    template: &'a [u8],
    output: String,
    consumed: usize,
    count: usize,
}

impl<'a> Substitution<'a> {
    fn new(text: &'a str, template: &'a [u8]) -> Self {
        Self {
            text,
            template,
            output: String::new(),
            consumed: 0,
            count: 0,
        }
    }

    fn append(&mut self, part: &str) -> Result<(), Error> {
        self.output
            .try_reserve(part.len())
            .map_err(|_| Error::allocation())?;
        self.output.push_str(part);
        Ok(())
    }

    fn replace(
        &mut self,
        start: usize,
        end: usize,
        slots: &[Option<NonMaxUsize>],
    ) -> Result<(), Error> {
        self.append(&self.text[self.consumed..start])?;
        let mut program = self.template;
        while !program.is_empty() {
            let (tag, rest) = program.split_at(4);
            let tag = u32::from_le_bytes(tag.try_into().unwrap());
            if tag & (1 << 31) == 0 {
                let (literal, rest) = rest.split_at(tag as usize);
                self.append(str::from_utf8(literal).expect("validated replacement literal"))?;
                program = rest;
            } else {
                let i = ((tag & !(1 << 31)) as usize) * 2;
                if i == 0 {
                    self.append(&self.text[start..end])?;
                } else if let Some(a) = slots[i] {
                    self.append(&self.text[a.get()..slots[i + 1].unwrap().get()])?;
                }
                program = rest;
            }
        }
        self.count += 1;
        self.consumed = end;
        Ok(())
    }

    fn finish(mut self) -> Result<(Option<String>, usize), Error> {
        if self.count == 0 {
            return Ok((None, 0));
        }
        self.append(&self.text[self.consumed..])?;
        Ok((Some(self.output), self.count))
    }
}

fn literal_substitution(
    needle: &str,
    text: &str,
    template: &[u8],
    edges: imre_regex::LiteralEdges,
) -> Result<(Option<String>, usize), Error> {
    let mut result = Substitution::new(text, template);
    let word = |c: char| c == '_' || super::text::python_alnum(c.encode_utf8(&mut [0; 4]));
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find(needle) {
        let start = cursor + offset;
        let end = start + needle.len();
        if edges.accepts(
            text[..start].chars().next_back().map(word),
            text[end..].chars().next().map(word),
        ) {
            result.replace(start, end, &[])?;
            if end > start {
                cursor = end;
                continue;
            }
        }
        // A rejected candidate can overlap the next one. For an empty
        // literal, try each Unicode boundary exactly once, including EOF.
        let Some(ch) = text[start..].chars().next() else {
            break;
        };
        cursor = start + ch.len_utf8();
    }
    result.finish()
}

/// Substitute all matches; a miss retains the original string.
///
/// # Safety
/// Root the compiled pattern and text. The compiler supplies an encoded
/// replacement of exactly `len` bytes, with valid capture indices and UTF-8 runs.
/// For subn, `layout` describes a static (str, int) tuple. For sub it is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_replace(
    pattern: *const Object,
    text: *const Str,
    template: *const u8,
    len: Word,
    layout: *const super::records::RecordDescriptor,
) -> *const c_void {
    // SAFETY: the static template is initialized even for an empty replacement;
    // neither the matching engine nor substitution can reenter the pattern.
    unsafe {
        let template = std::slice::from_raw_parts(template, crate::usize_of(len));
        let result = object(pattern).0.with_mut(|storage| {
            let Storage::RegexPattern(compiled) = storage else {
                unreachable!()
            };
            compiled.substitute(&*text, template)
        });
        substitution_result(result, text, layout)
    }
}

/// # Safety
/// The caller roots both strings. The static template may contain only
/// literal runs and references to group zero. The layout is as for imre_regex_replace.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_replace_literal(
    needle: *const Str,
    text: *const Str,
    template: *const u8,
    len: usize,
    layout: *const super::records::RecordDescriptor,
    edges: u32,
) -> *const c_void {
    // SAFETY: the compiler checked the template and retains both strings.
    unsafe {
        let template = std::slice::from_raw_parts(template, len);
        let result =
            literal_substitution(&*needle, &*text, template, imre_regex::LiteralEdges(edges));
        substitution_result(result, text, layout)
    }
}

unsafe fn substitution_result(
    result: Result<(Option<String>, usize), Error>,
    text: *const Str,
    layout: *const super::records::RecordDescriptor,
) -> *const c_void {
    // SAFETY: text is rooted, layout is null or describes a (str, int) tuple.
    unsafe {
        match result {
            Ok((output, count)) => {
                let result = output.map_or_else(
                    || StrOwner::acquire_word(text as Word),
                    |output| StrOwner::new(Str::from(output)),
                );
                if layout.is_null() {
                    StrOwner::into_raw(result).cast()
                } else {
                    let row = super::records::imre_record_new(layout);
                    row.write(StrOwner::into_raw(result) as Word);
                    row.add(1).write(Int::from_usize(count).into_raw());
                    row.cast_const().cast()
                }
            }
            Err(error) => error.returning(ptr::null()),
        }
    }
}

/// Execute Pattern.search, Pattern.match or Pattern.fullmatch against an evaluated text or bytes subject.
///
/// # Safety
/// The caller roots a compiled pattern and a subject of the indicated kind. The
/// result, when present, owns the subject and uses its original offset units.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_execute(
    pattern: *const Object,
    subject: *const c_void,
    subject_bytes: u32,
    anchored: u32,
) -> *const Object {
    // SAFETY: the original handles stay rooted and both bounds are omitted.
    unsafe { imre_regex_execute_region(pattern, subject, subject_bytes, anchored, 0, 0) }
}

/// # Safety
/// The same handles as imre_regex_execute, plus two rooted integer words.
/// A zero word denotes an omitted bound, distinct from Python integer zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_execute_region(
    pattern: *const Object,
    subject: *const c_void,
    subject_bytes: u32,
    anchored: u32,
    pos: usize,
    endpos: usize,
) -> *const Object {
    // SAFETY: matching cannot reenter the pattern. Validate the subject kind before
    // borrowing its representation, then retain that same typed owner on a hit.
    let result = unsafe {
        object(pattern).0.with_mut(|storage| {
            let bound = |word, default| {
                if word == 0 {
                    return Ok(default);
                }
                crate::signed_index(&Int::borrow(word))
                    .map(|n| n.max(0))
                    .ok_or_else(|| {
                        Error::new(
                            Kind::OverflowError,
                            "Python int too large to convert to C ssize_t",
                        )
                    })
            };
            // CPython parses both indices before checking the subject kind.
            let pos = bound(pos, 0)?;
            let endpos = bound(endpos, isize::MAX)?;
            let Storage::RegexPattern(compiled) = storage else {
                unreachable!()
            };
            let bytes = matches!(compiled.spelling, Spelling::Bytes(_));
            if bytes != (subject_bytes != 0) {
                return Err(Error::new(
                    Kind::TypeError,
                    if bytes {
                        "cannot use a bytes pattern on a string-like object"
                    } else {
                        "cannot use a string pattern on a bytes-like object"
                    },
                ));
            }
            let input: &[u8] = if bytes {
                &*subject.cast::<crate::Bytes>()
            } else {
                (&*subject.cast::<Str>()).as_bytes()
            };
            let offset = |index: isize| {
                let n = index as usize;
                if bytes || n == 0 || n >= input.len() {
                    return n.min(input.len());
                }
                let text = std::mem::ManuallyDrop::new(StrOwner::from_raw(subject.cast()));
                crate::string_cursor::region(&text, 0, index).len()
            };
            let (start, end) = (offset(pos), offset(endpos));
            // A bare empty pattern (including empty captures) can succeed
            // at pos even with endpos < pos for match alone. Never give
            // the regex engine an inverted span.
            if start > end && !(anchored == 1 && compiled.unconditional_empty) {
                return Ok(ptr::null());
            }
            let input = &input[..end.max(start)];
            let found = if anchored == 2 {
                compiled.full_match(input, start)?
            } else {
                compiled.search_from(input, start, anchored != 0)
            };
            if !found {
                return Ok(ptr::null());
            }
            let spans = compiled.visible_spans::<false>(input.len(), 0);
            let pattern = crate::ObjectOwner::acquire_word(pattern as Word);
            Ok(handle(if bytes {
                Storage::RegexBytesMatch(Match {
                    pattern,
                    text: crate::acquire_bytes(subject as Word),
                    spans,
                })
            } else {
                Storage::RegexMatch(Match {
                    pattern,
                    text: StrOwner::acquire_word(subject as Word),
                    spans,
                })
            }))
        })
    };
    finish(result, ptr::null())
}

/// A one-shot cursor over a checked pattern. Each match snapshots
/// the group spans and retains the original text independently of the cursor.
pub(super) struct FindIter {
    pattern: crate::ObjectOwner,
    text: StrOwner,
    offset: Option<NonMaxUsize>,
}

// A positioned cursor, including its character counter, fits an existing iterator payload.
const _: () =
    assert!(size_of::<(FindIter, usize)>() <= size_of::<super::mappings::MappingIterator>());

impl FindIter {
    /// Advance a byte-only or positioned cursor selected by its storage tag.
    pub(super) fn next<const POSITIONED: bool>(
        &mut self,
        char_offset: &mut usize,
    ) -> Result<Option<(super::OwnedWord, Option<super::OwnedWord>)>, Error> {
        if self.offset.is_none() {
            return Ok(None);
        }
        // SAFETY: this cursor owns a distinct pattern; a search cannot reenter or mutate the cursor.
        unsafe {
            self.pattern.0.with_mut(|storage| {
                let Storage::RegexPattern(compiled) = storage else {
                    unreachable!()
                };
                let Some(offset) = compiled.scan(self.text.as_str(), &mut self.offset)? else {
                    return Ok(None);
                };
                let start = compiled.slots[0].unwrap().get();
                let char_start = if POSITIONED {
                    *char_offset + self.text[offset..start].chars().count()
                } else {
                    0
                };
                let spans = compiled.visible_spans::<POSITIONED>(self.text.len(), char_start);
                if POSITIONED && self.offset.is_some() {
                    let end = compiled.slots[1].unwrap().get();
                    *char_offset = char_start + self.text[start..end].chars().count();
                }
                let found = handle(Storage::RegexMatch(Match {
                    pattern: crate::ObjectOwner::clone(&self.pattern),
                    text: StrOwner::clone(&self.text),
                    spans,
                }));
                // SAFETY: the match transfers one object owner to the shared cursor ABI.
                Ok(Some((
                    super::OwnedWord::from_owned(found as Word, super::words::WordKind::new(5)),
                    None,
                )))
            })
        }
    }
}

/// Iterate a pattern with checked progress without materializing the matches.
///
/// # Safety
/// Both pointers must be rooted native objects of the indicated types.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_finditer(
    pattern: *const Object,
    text: *const Str,
) -> *const Object {
    // SAFETY: both inputs are rooted by the caller.
    handle(Storage::RegexIterator(unsafe {
        retained_cursor(pattern, text)
    }))
}

/// Advance the character coordinate together with the regex engine's byte cursor.
///
/// # Safety
/// Both pointers must be rooted native objects of the indicated types.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_finditer_positions(
    pattern: *const Object,
    text: *const Str,
) -> *const Object {
    // SAFETY: both inputs are rooted by the caller.
    handle(Storage::RegexPositionIterator(
        unsafe { retained_cursor(pattern, text) },
        0,
    ))
}

/// Retain the pattern and subject before the caller releases its roots.
unsafe fn retained_cursor(pattern: *const Object, text: *const Str) -> FindIter {
    FindIter {
        // SAFETY: each input remains rooted while the cursor acquires its owner.
        pattern: unsafe { crate::ObjectOwner::acquire_word(pattern as Word) },
        // SAFETY: the original text is live through this acquisition.
        text: unsafe { crate::StrOwner::acquire_word(text as Word) },
        offset: NonMaxUsize::new(0),
    }
}

/// Python text indices count code points; binary captures use the engine's byte indices.
pub(super) trait Subject {
    const KIND: u32;
    fn offset(&self, spans: &Spans, byte: usize) -> usize;
    fn owned_slice(&self, start: usize, end: usize) -> Word;
    fn write_slice(&self, start: usize, end: usize, out: &mut String) -> std::fmt::Result;
}

impl Subject for StrOwner {
    const KIND: u32 = 3;
    fn offset(&self, spans: &Spans, byte: usize) -> usize {
        spans.char_offset(self, byte)
    }
    fn owned_slice(&self, start: usize, end: usize) -> Word {
        let part = if start == 0 && end == self.len() {
            self.clone()
        } else {
            super::text::owned_string(&self[start..end])
        };
        StrOwner::into_raw(part) as Word
    }
    fn write_slice(&self, start: usize, end: usize, out: &mut String) -> std::fmt::Result {
        super::exceptions::write_quoted_repr(&self[start..end], out)
    }
}

impl Subject for crate::BytesOwner {
    const KIND: u32 = 8;
    fn offset(&self, _spans: &Spans, byte: usize) -> usize {
        byte
    }
    fn owned_slice(&self, start: usize, end: usize) -> Word {
        let part = if start == 0 && end == self.len() {
            self.clone()
        } else {
            super::bytes::copied_bytes(&self[start..end])
        };
        crate::BytesOwner::into_raw(part) as Word
    }
    fn write_slice(&self, start: usize, end: usize, out: &mut String) -> std::fmt::Result {
        super::write_bytes_repr(out, &self[start..end]);
        Ok(())
    }
}

impl<T: Subject> Match<T> {
    pub(super) fn write_repr(&self, output: &mut impl std::fmt::Write) -> std::fmt::Result {
        let (start, end) = self
            .spans
            .get(0)
            .flatten()
            .expect("a match owns group zero");
        let mut text = String::new();
        self.text.write_slice(start, end, &mut text)?;
        // CPython's %.50R precision applies to the quoted spelling in code points.
        if let Some((cut, _)) = text.char_indices().nth(50) {
            text.truncate(cut);
        }
        write!(
            output,
            "<re.Match object; span=({}, {}), match={text}>",
            self.text.offset(&self.spans, start),
            self.text.offset(&self.spans, end)
        )
    }

    /// Nonparticipating captures return a null optional, even when empty slices are possible.
    fn substring(&self, span: Option<(usize, usize)>) -> Word {
        span.map_or(0, |(start, end)| self.text.owned_slice(start, end))
    }

    unsafe fn group(&self, selector: Word, named: u32) -> Result<*const c_void, Error> {
        // SAFETY: the caller roots the match and selector.
        Ok(self.substring(unsafe { self.span(selector, named) }?) as *const c_void)
    }

    unsafe fn bound(&self, selector: Word, named: u32, end: u32) -> Result<Word, Error> {
        // SAFETY: the caller roots the match and selector.
        Ok(match unsafe { self.span(selector, named)? } {
            Some((a, b)) => {
                Int::from_usize(self.text.offset(&self.spans, if end == 0 { a } else { b }))
                    .into_raw()
            }
            None => Int::small(-1).unwrap().into_raw(),
        })
    }

    /// Distinguishes an unknown selector (IndexError) from a nonparticipating group.
    #[inline(always)] // Keep the scalar span in the calling group or bound operation.
    unsafe fn span(&self, selector: Word, named: u32) -> Result<Option<(usize, usize)>, Error> {
        let index = if named == 0 {
            // SAFETY: the ABI roots an integer selector's canonical word. Every
            // in-range group index is a small integer, so a boxed integer misses.
            unsafe { Int::borrow(selector) }
                .as_small()
                .and_then(|i| usize::try_from(i).ok())
        } else {
            // SAFETY: named selectors root a string. The match owns the pattern,
            // distinct from its own object, and read access cannot call user code.
            unsafe {
                let name = (&*(selector as *const Str)).as_str();
                self.pattern.0.with(|storage| {
                    let Storage::RegexPattern(pattern) = storage else {
                        unreachable!()
                    };
                    let groups = pattern.regex.group_info();
                    if pattern.slots.len() <= 16 {
                        groups
                            .pattern_names(PatternID::ZERO)
                            .position(|n| n == Some(name))
                    } else {
                        groups.to_index(PatternID::ZERO, name)
                    }
                })
            }
        };
        index
            .and_then(|i| self.spans.get(i))
            .ok_or_else(|| Error::new(Kind::IndexError, "no such group"))
    }
}

/// Return the selected capture with the original subject's type and spelling.
///
/// # Safety
/// Root a Match and one canonical int (named == 0) or string (named != 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_group(
    value: *const Object,
    selector: Word,
    named: u32,
) -> *const c_void {
    // SAFETY: the match and selector remain rooted; no borrowed slice escapes.
    let result = unsafe {
        object(value).0.with(|storage| match storage {
            Storage::RegexMatch(m) => m.group(selector, named),
            Storage::RegexBytesMatch(m) => m.group(selector, named),
            _ => fail("SystemError", "expected a regex match"),
        })
    };
    finish(result, ptr::null())
}

/// Copies the named captures in declaration order into a fresh mutable mapping.
///
/// # Safety
/// The caller roots a live match. It owns its pattern and matched subject throughout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_groupdict(value: *const Object) -> *const Object {
    // SAFETY: the caller roots the match and expects its concrete capture kind.
    unsafe { capture_mapping(value, false) }
}

/// Make a fresh dict[str, str | bytes | None] from either kind of match.
///
/// # Safety
/// The caller roots the match and uses the optional union layout for values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_groupdict_union(value: *const Object) -> *const Object {
    // SAFETY: the caller roots the match and expects a mixed dictionary.
    unsafe { capture_mapping(value, true) }
}

unsafe fn capture_mapping(value: *const Object, mixed: bool) -> *const Object {
    // SAFETY: the caller roots the match during this borrow.
    let result = unsafe {
        object(value).0.with(|storage| match storage {
            Storage::RegexMatch(m) => m.groupdict(mixed),
            Storage::RegexBytesMatch(m) => m.groupdict(mixed),
            _ => fail("SystemError", "expected a regex match"),
        })
    };
    finish(result, ptr::null())
}

impl<T: Subject> Match<T> {
    fn groupdict(&self, mixed: bool) -> Result<*const Object, Error> {
        use super::mappings::Mapping;
        use super::words::{NULLABLE, OwnedWord, WordKind};
        let key_kind = WordKind::new(3);
        let value_kind = WordKind::new((if mixed { 9 } else { T::KIND }) | NULLABLE);
        let mut entries = Mapping::new(key_kind.raw(), value_kind.raw());
        // SAFETY: this read only uses immutable capture metadata, while the match owns its pattern.
        unsafe {
            self.pattern.0.with(|storage| {
                let Storage::RegexPattern(pattern) = storage else {
                    unreachable!()
                };
                for (index, name) in &pattern.named_groups {
                    let key = StrOwner::into_raw(StrOwner::clone(name)) as Word;
                    let mut capture = self.substring(self.spans.get(*index).unwrap());
                    if mixed {
                        capture = super::unions::text_or_bytes(capture, T::KIND);
                    }
                    entries.insert_unique(
                        OwnedWord::from_owned(key, key_kind),
                        OwnedWord::from_owned(capture, value_kind),
                    )?;
                }
                Ok(handle(Storage::Dictionary(
                    crate::objects::mappings::TableOwner::new(entries),
                )))
            })
        }
    }
}

/// Checks participation without allocating the capture substring.
///
/// # Safety
/// Root the same Match and selector types as `imre_regex_group`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_present(
    value: *const Object,
    selector: Word,
    named: u32,
) -> u32 {
    // SAFETY: the match and selector are rooted throughout this read.
    let result = unsafe {
        object(value).0.with(|storage| {
            match storage {
                Storage::RegexMatch(m) => m.span(selector, named),
                Storage::RegexBytesMatch(m) => m.span(selector, named),
                _ => fail("SystemError", "expected a regex match"),
            }
            .map(|span| u32::from(span.is_some()))
        })
    };
    finish(result, 0)
}

/// Returns Python's code-point start or end index, or -1 for a nonparticipating group.
///
/// # Safety
/// Root the same match and selector types as `imre_regex_group`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_regex_bound(
    value: *const Object,
    selector: Word,
    named: u32,
    end: u32,
) -> Word {
    // SAFETY: the caller roots both handles. Every regex span is a UTF-8 boundary.
    let result = unsafe {
        object(value).0.with(|storage| match storage {
            Storage::RegexMatch(m) => m.bound(selector, named, end),
            Storage::RegexBytesMatch(m) => m.bound(selector, named, end),
            _ => fail("SystemError", "expected a regex match"),
        })
    };
    finish(result, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{imre_error_pending, imre_error_take, imre_exception_matches};

    #[test]
    fn dynamic_patterns_preserve_flags_anchors_and_named_captures() {
        let spelling = Str::new("a (?P<suffix>b)$");
        let text = StrOwner::new(Str::new("ab\n"));
        // SAFETY: the input strings and the owned match stay rooted through the group read.
        unsafe {
            let subject = StrOwner::as_ptr(&text);
            assert!(imre_regex_search_text(&spelling, subject, true, false).is_null());
            let m = imre_regex_search_text(&spelling, subject, true, true);
            assert!(!m.is_null());
            let found = ObjectOwner::from_raw(m);
            let name = Str::new("suffix");
            let suffix =
                imre_regex_group(ObjectOwner::as_ptr(&found), &name as *const Str as usize, 1);
            assert!(!suffix.is_null());
            assert_eq!(StrOwner::from_raw(suffix.cast()).as_str(), "b");
        }
    }

    #[test]
    fn ascii_fullmatch_observes_both_bounds_and_rejects_multibyte_text() {
        let members = std::array::from_fn(|i| u8::from((i as u8).is_ascii_hexdigit()));
        // SAFETY: the temporary string and complete table outlive each call.
        let matches =
            |s: &str, lo, hi| unsafe { imre_regex_ascii_fullmatch(&Str::new(s), &members, lo, hi) };
        assert!(matches("", 0, 0));
        assert!(!matches("", 1, Word::MAX));
        assert!(matches("f0A", 3, 3));
        assert!(matches("f0A", 1, Word::MAX));
        assert!(!matches("f0A", 0, 2));
        assert!(!matches("f0A", 4, 8));
        assert!(!matches("éA", 2, 3));
        assert!(!matches("a\n", 0, Word::MAX));
    }

    #[test]
    fn wide_and_long_capture_snapshots_preserve_exact_offsets() {
        let spelling = r"(\x61)(b)?(c)?(d)?(e)?(?P<last>f)";
        let pattern = "(a)(b)?(c)?(d)?(e)?(?P<last>f)";
        for text in ["af".to_owned(), format!("{}af", "é".repeat(40_000))] {
            let prefix_chars = text.chars().count() - 2;
            let text = StrOwner::new(Str::from(text));
            // SAFETY: the helper owns each ABI handle until its last access.
            unsafe {
                let bytes = LiteralPattern {
                    source: pattern,
                    spelling: spelling.as_bytes(),
                    bytes: false,
                    supplied_flags: 0,
                    verbose: false,
                }
                .encode();
                let compiled =
                    crate::ObjectOwner::from_raw(imre_regex_literal(bytes.as_ptr(), bytes.len()));
                let original = StrOwner::from_raw(
                    imre_regex_spelling(crate::ObjectOwner::as_ptr(&compiled)).cast(),
                );
                assert_eq!(original.as_str(), spelling);
                let found = crate::ObjectOwner::from_raw(imre_regex_execute(
                    crate::ObjectOwner::as_ptr(&compiled),
                    StrOwner::as_ptr(&text).cast(),
                    0,
                    0,
                ));
                let m = crate::ObjectOwner::as_ptr(&found);
                let last = Str::new("last");
                assert_eq!(
                    Int::borrow(imre_regex_bound(m, 1, 0, 0)).as_small(),
                    Some(prefix_chars as i64)
                );
                assert_eq!(
                    Int::borrow(imre_regex_bound(m, 13, 0, 1)).as_small(),
                    Some(prefix_chars as i64 + 2)
                );
                assert_eq!(
                    *StrOwner::from_raw(imre_regex_group(m, &last as *const Str as Word, 1).cast()),
                    "f"
                );
                assert_eq!(imre_regex_present(m, 5, 0), 0);
                assert_eq!(imre_regex_present(m, 13, 0), 1);
                assert_eq!(imre_regex_present(m, 15, 0), 0);
                let error = crate::ObjectOwner::from_raw(imre_error_take());
                assert_eq!(
                    imre_exception_matches(
                        crate::ObjectOwner::as_ptr(&error),
                        Kind::IndexError as u32
                    ),
                    1
                );
            }
        }
    }

    #[test]
    fn impossible_alternatives_do_not_disable_required_literals() {
        let mut pattern = Pattern::new(r"^(one.+)|\P{any}|(.* two .*)|\P{any}|(three.*)");
        assert!(!pattern.could_match(b"ordinary line", true));
        for text in ["one!", "a two b", "three"] {
            assert!(pattern.match_start(text.as_bytes()));
        }

        let mut empty = Pattern::new(r"^(one.+)|\P{any}|()");
        assert!(empty.match_start(b"ordinary line"));

        let mut nested = Pattern::new("one|(two+|[0&&1]|three)");
        assert!(nested.match_start(b"three"));
        assert!(nested.search(b"before twoo"));
    }

    #[test]
    fn unexpected_zero_width_match_returns_an_error() {
        let mut empty = Pattern::new("a?|[0&&1]|b");
        assert!(empty.substitute("x", &[]).is_err());
        let mut cursor = FindIter {
            pattern: crate::ObjectOwner::new(Object(StorageCell::new(Storage::RegexPattern(
                Box::new(empty),
            )))),
            text: StrOwner::new(Str::new("x")),
            offset: NonMaxUsize::new(0),
        };
        assert!(cursor.next::<true>(&mut 0).is_err());
        assert!(cursor.offset.is_none());
    }

    #[test]
    fn failed_first_prefix_and_bounded_engine_limit_fall_back() {
        let mut pattern = Pattern::new("a[ab]+Z");
        assert!(pattern.search(b"a!abc abbaZ"));
        assert_eq!(pattern.slots[0].unwrap().get(), 6);
        let limit = pattern.anchored.as_ref().unwrap().max_haystack_len();
        let long = format!("a{}Z", "b".repeat(limit + 1));
        assert!(pattern.search(long.as_bytes()));
        assert_eq!(pattern.slots[1].unwrap().get(), long.len());
    }

    #[test]
    fn anchored_captures_without_a_fixed_prefix_match_the_general_engine() {
        let mut pattern = Pattern::new(r"(?P<sign>[+-])? *(?P<code>[A-Z]+):(.+)");
        let bounded = pattern.anchored.as_ref().unwrap();
        assert_eq!(bounded.first, None);
        let long = format!("B:{}", "x".repeat(bounded.max_haystack_len() + 1));
        for text in ["-  XY:é", "B:x", "bad A:x", long.as_str()] {
            let mut expected = vec![None; pattern.slots.len()];
            let found = pattern
                .regex
                .search_slots_with(
                    &mut pattern.cache,
                    &Input::new(text).anchored(Anchored::Yes),
                    &mut expected,
                )
                .is_some();
            assert_eq!(pattern.match_start(text.as_bytes()), found);
            if found {
                assert_eq!(pattern.slots, expected);
            }
        }
    }

    #[test]
    fn captures_own_their_input_and_survive_subsequent_searches() {
        let source = "(?P<optional>x)?(?P<empty>y*)Π";
        let text = StrOwner::new(Str::new("🌍éΠ"));
        let input = StrOwner::downgrade(&text);
        // SAFETY: every call uses the declared owners; returned owners are consumed once.
        unsafe {
            let pattern = crate::ObjectOwner::from_raw(handle(Storage::RegexPattern(Box::new(
                Pattern::new(source),
            ))));
            let matched = crate::ObjectOwner::from_raw(imre_regex_execute(
                crate::ObjectOwner::as_ptr(&pattern),
                StrOwner::as_ptr(&text).cast(),
                0,
                0,
            ));
            let other = StrOwner::new(Str::new("xyyΠ"));
            drop(crate::ObjectOwner::from_raw(imre_regex_execute(
                crate::ObjectOwner::as_ptr(&pattern),
                StrOwner::as_ptr(&other).cast(),
                0,
                0,
            )));
            let miss = StrOwner::new(Str::new("xyz"));
            assert!(
                imre_regex_execute(
                    crate::ObjectOwner::as_ptr(&pattern),
                    StrOwner::as_ptr(&miss).cast(),
                    0,
                    0
                )
                .is_null()
            );
            drop((pattern, text));
            let m = crate::ObjectOwner::as_ptr(&matched);
            assert_eq!(*StrOwner::from_raw(imre_regex_group(m, 1, 0).cast()), "Π");
            assert!(imre_regex_group(m, 3, 0).is_null());
            let empty = Str::new("empty");
            assert_eq!(
                *StrOwner::from_raw(imre_regex_group(m, &empty as *const Str as Word, 1).cast()),
                ""
            );
            assert_eq!(
                Int::borrow(imre_regex_bound(m, 1, 0, 0)).as_small(),
                Some(2)
            );
            assert_eq!(
                Int::borrow(imre_regex_bound(m, 1, 0, 1)).as_small(),
                Some(3)
            );
            assert_eq!(
                Int::borrow(imre_regex_bound(m, 3, 0, 1)).as_small(),
                Some(-1)
            );
            assert_eq!(imre_error_pending(), 0);
            let missing = Str::new("missing");
            for (selector, named) in [(&missing as *const Str as Word, 1), (7, 0), (Word::MAX, 0)] {
                assert!(imre_regex_group(m, selector, named).is_null());
                let error = crate::ObjectOwner::from_raw(imre_error_take());
                assert_eq!(
                    imre_exception_matches(
                        crate::ObjectOwner::as_ptr(&error),
                        Kind::IndexError as u32
                    ),
                    1
                );
            }
            assert!(input.upgrade().is_some());
            drop(matched);
            assert!(input.upgrade().is_none());
        }
    }
}
