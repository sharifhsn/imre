//! Translate the supported Python lexical forms, then let the native regex parser
//! validate precedence, character ranges, repetition, captures, and engine limits.

mod casefold;
mod named;

use std::fmt::Write;

use regex_automata::{PatternID, meta::Regex};
use regex_syntax::hir::{Hir, HirKind};

// Python str.isspace(), also used by Unicode `re`, includes four C0 separators
// omitted from the Unicode White_Space property used by the Rust engine.
const SPACE: &str =
    r"\x09-\x0d\x1c-\x20\x85\xa0\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}";

/// Python's capture-number limit (CPython Modules/_sre/sre.h).
pub const MAX_GROUPS: u32 = if usize::BITS > 32 {
    i32::MAX as u32 / 2
} else {
    isize::MAX as u32 / size_of::<usize>() as u32 / 2
};

/// The matcher consumes this suffix, but Python's group zero ends at its start.
/// Keep the runtime's existing name for the final newline before a dollar
/// anchor. The dot prevents collisions with Python capture names.
pub const HIDDEN_SUFFIX: &str = "imre.eol";
pub const FINAL_NEWLINE_ANCHOR: &str = r"(?P<imre.eol>\n)?\z";

/// Translate Python's ASCII character classes inside or outside a bracket expression.
fn ascii_class(escape: char) -> Option<&'static str> {
    Some(match escape {
        'd' => "[0-9]",
        'D' => "[^0-9]",
        'w' => "[A-Za-z0-9_]",
        'W' => "[^A-Za-z0-9_]",
        's' => r"[\x09-\x0d\x20]",
        'S' => r"[^\x09-\x0d\x20]",
        _ => return None,
    })
}

/// The engine expression and capture layout corresponding to a Python pattern.
pub struct FixedPattern {
    pub source: String,
    pub verbose: bool,
    pub progress: MatchProgress,
    pub groups: Vec<Capture>,
    pub ascii_repeat: Option<AsciiRepeat>,
}

/// One repeated ASCII atom. For a full match, greediness cannot affect acceptance.
pub struct AsciiRepeat {
    pub members: Box<[u8; 256]>,
    pub min: u32,
    pub max: Option<u32>,
}

/// CPython's regex flag bits, shared by checked patterns and the registered re module.
pub mod flags {
    pub const IGNORECASE: i64 = 2;
    pub const LOCALE: i64 = 4;
    pub const MULTILINE: i64 = 8;
    pub const DOTALL: i64 = 16;
    pub const UNICODE: i64 = 32;
    pub const VERBOSE: i64 = 64;
    pub const DEBUG: i64 = 128;
    pub const ASCII: i64 = 256;
}

/// The immutable input used to intern and materialize a checked pattern.
/// The translated source is UTF-8 even when the original spelling is arbitrary bytes.
pub struct LiteralPattern<'a> {
    pub bytes: bool,
    pub supplied_flags: u16,
    pub verbose: bool,
    pub source: &'a str,
    pub spelling: &'a [u8],
}

impl<'a> LiteralPattern<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let [lo, hi] = self.supplied_flags.to_le_bytes();
        let header = [u8::from(self.bytes), u8::from(self.verbose), lo, hi];
        [&header[..], self.source.as_bytes(), &[0xff], self.spelling].concat()
    }

    pub fn decode(data: &'a [u8]) -> Option<Self> {
        let ([bytes, verbose, lo, hi], payload) = data.split_first_chunk::<4>()?;
        let separator = payload.iter().position(|&b| b == 0xff)?;
        Some(Self {
            bytes: *bytes != 0,
            supplied_flags: u16::from_le_bytes([*lo, *hi]),
            verbose: *verbose != 0,
            source: str::from_utf8(&payload[..separator]).ok()?,
            spelling: &payload[separator + 1..],
        })
    }
}

/// Preserve byte literals outside ASCII in the regex parser's text input.
pub fn byte_pattern(bytes: &[u8]) -> String {
    let mut source = String::with_capacity(bytes.len());
    let mut escaped = false;
    for &b in bytes {
        if b.is_ascii() {
            source.push(char::from(b));
            escaped = b == b'\\' && !escaped;
        } else {
            if !escaped {
                source.push('\\');
            }
            write!(source, "x{b:02x}").unwrap();
            escaped = false;
        }
    }
    source
}

/// Find the next maximal byte run without revisiting an accepted byte.
fn next_byte_run(
    bytes: &[u8],
    members: &[u8; 256],
    offset: usize,
) -> Option<std::ops::Range<usize>> {
    let skip = bytes[offset..]
        .iter()
        .position(|&b| members[usize::from(b)] != 0)?;
    let start = offset + skip;
    let mut end = start + 1;
    while end < bytes.len() && members[usize::from(bytes[end])] != 0 {
        end += 1;
    }
    Some(start..end)
}

/// Stream the boundaries of one byte class. A full block contributes one bit
/// for every change between accepted and rejected bytes.
pub struct ByteRuns<'a> {
    members: &'a [u8; 256],
    ranges: Option<[(u8, u8); 3]>,
    offset: usize,
    changes: u32,
    previous: u32,
}

impl<'a> ByteRuns<'a> {
    /// Prepare the class for a subject of the given byte length.
    pub fn new(members: &'a [u8; 256], len: usize) -> Self {
        let ranges = if len >= 256 {
            small_ranges(members)
        } else {
            None
        };
        Self {
            members,
            ranges,
            offset: 0,
            changes: 0,
            previous: 0,
        }
    }

    /// Visit successive maximal runs. The caller can reborrow its subject
    /// between fields when allocating the result can move the owning slot.
    #[inline]
    pub fn next(&mut self, bytes: &[u8]) -> Option<std::ops::Range<usize>> {
        if self.ranges.is_none() {
            let run = next_byte_run(bytes, self.members, self.offset)?;
            self.offset = run.end;
            return Some(run);
        }
        let start = self.boundary(bytes)?;
        Some(start..self.boundary(bytes).unwrap_or(bytes.len()))
    }

    #[inline]
    fn boundary(&mut self, bytes: &[u8]) -> Option<usize> {
        if self.changes == 0 {
            self.fill(bytes)?;
        }
        let bit = self.changes.trailing_zeros();
        self.changes &= self.changes - 1;
        Some(self.offset - 32 + bit as usize)
    }

    // Keep the live block and its range tests out of the per-field path.
    #[inline(never)]
    fn fill(&mut self, bytes: &[u8]) -> Option<()> {
        let ranges = self.ranges.as_ref()?;
        while self.changes == 0 {
            let remaining = bytes.get(self.offset..).filter(|tail| !tail.is_empty())?;
            let mask = if let Some(block) = remaining.first_chunk::<32>() {
                block_mask(block, ranges)
            } else {
                remaining.iter().enumerate().fold(0, |mask, (i, &byte)| {
                    mask | (u32::from(self.members[usize::from(byte)] != 0) << i)
                })
            };
            self.changes = mask ^ ((mask << 1) | self.previous);
            self.previous = mask >> 31;
            self.offset += 32;
        }
        Some(())
    }
}

fn block_mask(block: &[u8; 32], ranges: &[(u8, u8); 3]) -> u32 {
    let mut flags = [0; 32];
    for (flag, &byte) in flags.iter_mut().zip(block) {
        *flag = 0u8.wrapping_sub(u8::from(
            (byte.wrapping_sub(ranges[0].0) <= ranges[0].1)
                | (byte.wrapping_sub(ranges[1].0) <= ranges[1].1)
                | (byte.wrapping_sub(ranges[2].0) <= ranges[2].1),
        ));
    }
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{_mm_loadu_si128, _mm_movemask_epi8};
        // SAFETY: SSE2 is available on x86-64 and both loads fit in flags.
        unsafe {
            let lo = _mm_loadu_si128(flags.as_ptr().cast());
            let hi = _mm_loadu_si128(flags.as_ptr().add(16).cast());
            _mm_movemask_epi8(lo) as u32 | ((_mm_movemask_epi8(hi) as u32) << 16)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        portable_mask(&flags)
    }
}

#[cfg(any(test, not(target_arch = "x86_64")))]
fn portable_mask(flags: &[u8; 32]) -> u32 {
    // Gather the low bit of each byte into the high byte of the product.
    let mut mask = 0;
    for (i, group) in flags.as_chunks::<8>().0.iter().enumerate() {
        let low = u64::from_le_bytes(*group) & 0x0101_0101_0101_0101;
        let packed = low.wrapping_mul(0x0102_0408_1020_4080) >> 56;
        mask |= (packed as u32) << (i * 8);
    }
    mask
}

/// Up to three inclusive ranges, stored as lower bounds and widths. Repeat
/// the first range in unused lanes so all three comparisons are independent.
pub fn small_ranges(members: &[u8; 256]) -> Option<[(u8, u8); 3]> {
    let mut ranges = [(0, 0); 3];
    let mut count = 0;
    let mut start = 0;
    for run in members.chunk_by(|a, b| (*a == 0) == (*b == 0)) {
        if run[0] != 0 {
            let range = (start as u8, (run.len() - 1) as u8);
            if count == 0 {
                ranges.fill(range);
            }
            *ranges.get_mut(count)? = range;
            count += 1;
        }
        start += run.len();
    }
    (count != 0).then_some(ranges)
}

/// Encode a greedy scalar class as a byte lookup followed by little-endian
/// change points for non-ASCII scalars. A single enclosing findall capture
/// yields the same string as the complete match.
pub fn collection(pattern: &FixedPattern, whole_capture: bool, bytes: bool) -> Option<Collection> {
    let hir = regex_syntax::Parser::new().parse(&pattern.source).ok()?;
    // Literal extraction can include a consumed assertion. Only the match
    // iterator knows how to restore its visible end and reuse the suffix.
    if hir.properties().explicit_captures_len() + 1 != pattern.groups.len() {
        return None;
    }
    if whole_capture && pattern.groups.len() > 2 {
        let fields = pattern.groups.len() - 1;
        let program = capture_program(&hir, fields, bytes)?;
        return Some(Collection::Rows { fields, program });
    }
    let atom = match (pattern.groups.len(), hir.kind()) {
        (1, _) => &hir,
        (2, HirKind::Capture(capture)) if whole_capture && capture.index == 1 => &capture.sub,
        _ => return None,
    };
    if let Some(members) = run_class(atom, bytes) {
        return Some(Collection::Runs(members));
    }
    literal_program(atom, bytes).map(Collection::Literals)
}

#[derive(Clone)]
pub enum Collection {
    Runs(Vec<u8>),
    Literals(Vec<u8>),
    Rows { fields: usize, program: Vec<u8> },
}

fn ascii_repeat(hir: &Hir) -> Option<AsciiRepeat> {
    let HirKind::Repetition(repeat) = hir.kind() else {
        return None;
    };
    // In text mode a single-byte scalar is ASCII, so byte and repetition
    // counts coincide and every non-ASCII UTF-8 byte fails the lookup.
    if repeat.sub.properties().maximum_len() != Some(1) {
        return None;
    }
    let members = class_members(&repeat.sub, false)?;
    Some(AsciiRepeat {
        members: members.into_boxed_slice().try_into().ok()?,
        min: repeat.min,
        max: repeat.max,
    })
}

fn run_class(atom: &Hir, bytes: bool) -> Option<Vec<u8>> {
    let HirKind::Repetition(repeat) = atom.kind() else {
        return None;
    };
    if !repeat.greedy || repeat.min != 1 || repeat.max.is_some() {
        return None;
    }
    class_members(&repeat.sub, bytes)
}

fn class_members(atom: &Hir, bytes: bool) -> Option<Vec<u8>> {
    use regex_syntax::hir::Class;
    let mut members = vec![0; 256];
    let mut add = |start: char, end: char| {
        let start = start as u32;
        let end = end as u32 + 1;
        if bytes {
            members[start.min(256) as usize..end.min(256) as usize].fill(1);
            return;
        }
        if start < 128 {
            members[start as usize..end.min(128) as usize].fill(1);
        }
        if end > 128 {
            if start <= 128 && end == 0x110000 {
                // Every non-ASCII scalar matches, independent of its UTF-8 width.
                members[128..256].fill(1);
            } else {
                members.extend_from_slice(&start.max(128).to_le_bytes());
                members.extend_from_slice(&end.to_le_bytes());
            }
        }
    };
    match atom.kind() {
        HirKind::Class(Class::Bytes(class)) if bytes => {
            for range in class.ranges() {
                add(char::from(range.start()), char::from(range.end()));
            }
        }
        HirKind::Class(Class::Unicode(class)) => {
            for range in class.ranges() {
                add(range.start(), range.end());
            }
        }
        HirKind::Literal(literal) => {
            let mut chars = std::str::from_utf8(&literal.0).ok()?.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            add(ch, ch);
        }
        _ => return None,
    }
    Some(members)
}

/// Lower concatenations with compulsory, source-ordered fields. A repeated
/// class must be disjoint from the next atom's first byte, so consuming the
/// maximal run never takes a byte the suffix needs.
fn capture_program(hir: &regex_syntax::hir::Hir, fields: usize, bytes: bool) -> Option<Vec<u8>> {
    let HirKind::Concat(atoms) = hir.kind() else {
        return None;
    };
    let mut program = Vec::new();
    let mut previous_run = None;
    let mut captures = 0;
    for atom in atoms {
        let captured = matches!(atom.kind(), HirKind::Capture(_));
        let atom = if let HirKind::Capture(capture) = atom.kind() {
            captures += 1;
            if capture.index as usize != captures {
                return None;
            }
            &capture.sub
        } else {
            atom
        };
        let (run, data) = match atom.kind() {
            HirKind::Literal(literal) => (false, literal_bytes(&literal.0, bytes)?),
            _ => (true, run_class(atom, bytes)?),
        };
        if data.is_empty() || (run && data.len() != 256) {
            return None;
        }
        if let Some(start) = previous_run {
            let previous = &program[start..start + 256];
            let overlaps = if run {
                data.iter().zip(previous).any(|(&a, &b)| a & b != 0)
            } else {
                previous[usize::from(data[0])] != 0
            };
            if overlaps {
                return None;
            }
        }
        program.push(u8::from(run) | (u8::from(captured) << 1));
        program.extend_from_slice(&u16::try_from(data.len()).ok()?.to_le_bytes());
        previous_run = run.then_some(program.len());
        program.extend_from_slice(&data);
    }
    (captures == fields).then_some(program)
}

fn literal_bytes(value: &[u8], bytes: bool) -> Option<Vec<u8>> {
    if bytes {
        std::str::from_utf8(value)
            .ok()?
            .chars()
            .map(|ch| u8::try_from(u32::from(ch)).ok())
            .collect()
    } else {
        Some(value.to_vec())
    }
}

/// Group complete, nonempty literals by leading byte while retaining Python's
/// branch order inside each group. The first four bytes select a first-byte
/// search, followed by 257 little-endian offsets and length-prefixed literals.
fn literal_program(hir: &regex_syntax::hir::Hir, bytes: bool) -> Option<Vec<u8>> {
    use regex_syntax::hir::literal::Extractor;
    if !hir.properties().look_set().is_empty() {
        return None;
    }
    let seq = Extractor::new().extract(hir);
    if !seq.is_exact() {
        return None;
    }
    let mut literals = Vec::new();
    for literal in seq.literals()? {
        let value = literal_bytes(literal.as_bytes(), bytes)?;
        if value.is_empty() || value.len() > 255 {
            return None;
        }
        literals.push(value);
    }
    if literals.is_empty() {
        return None;
    }
    let mut header = vec![0; 4];
    let mut payload = Vec::new();
    for first in 0..=u8::MAX {
        let offset = u16::try_from(payload.len()).ok()?;
        header.extend_from_slice(&offset.to_le_bytes());
        for literal in literals.iter().filter(|s| s[0] == first) {
            payload.push(literal.len() as u8);
            payload.extend_from_slice(literal);
        }
        if payload.len() != usize::from(offset) && header[0] < 4 {
            header[0] += 1;
            let count = usize::from(header[0]);
            if count < 4 {
                header[count] = first;
            }
        }
    }
    header.extend_from_slice(&u16::try_from(payload.len()).ok()?.to_le_bytes());
    header.extend_from_slice(&payload);
    Some(header)
}

/// A capture may be unnamed or absent on some successful paths.
pub struct Capture {
    pub name: Option<String>,
    pub required: bool,
}

/// Keep a zero-count group's capture slots when regex-syntax simplifies repetitions.
fn preserve_zero_repeat_groups(source: String) -> Result<String, String> {
    use regex_syntax::ast::{Ast, RepetitionKind::Range, RepetitionRange, parse::Parser};

    if !source.contains('{') || !source.contains('0') || !source.contains('(') {
        return Ok(source);
    }
    let ast = Parser::new().parse(&source).map_err(|e| e.to_string())?;
    let mut nodes = vec![&ast];
    let mut edits = Vec::new();
    while let Some(node) = nodes.pop() {
        match node {
            Ast::Repetition(rep) => {
                if matches!(*rep.ast, Ast::Group(_))
                    && matches!(
                        rep.op.kind,
                        Range(RepetitionRange::Exactly(0) | RepetitionRange::Bounded(0, 0))
                    )
                {
                    // The disjoint digits form an empty class in both text and byte
                    // regexes without folding a Unicode-wide class under ignore-case.
                    let group = rep.ast.span();
                    edits.push((group.start.offset, group.start.offset, "(?:[0&&1]"));
                    edits.push((group.end.offset, rep.span.end.offset, ")?"));
                }
                nodes.push(&rep.ast);
            }
            Ast::Group(group) => nodes.push(&group.ast),
            Ast::Concat(concat) => nodes.extend(&concat.asts),
            Ast::Alternation(alt) => nodes.extend(&alt.asts),
            _ => {}
        }
    }
    if edits.is_empty() {
        return Ok(source);
    }
    edits.sort_unstable();
    let mut output = String::with_capacity(source.len());
    let mut copied = 0;
    for (start, end, replacement) in edits {
        output.push_str(&source[copied..start]);
        output.push_str(replacement);
        copied = end;
    }
    output.push_str(&source[copied..]);
    Ok(output)
}

/// Translate the supported Python pattern grammar without changing search semantics.
pub fn translate(pattern: &str, verbose: bool) -> Result<FixedPattern, String> {
    translate_with_flags(pattern, verbose, false, false)
}

/// Translate with the character classes selected by Python's ASCII flag.
fn translate_with_flags(
    pattern: &str,
    verbose: bool,
    ascii: bool,
    dotall: bool,
) -> Result<FixedPattern, String> {
    translate_pattern(
        pattern,
        verbose,
        if ascii {
            Alphabet::Ascii
        } else {
            Alphabet::Unicode
        },
        dotall,
        true,
    )
}

/// Character and case rules for Python pattern escapes.
#[derive(Clone, Copy, PartialEq)]
pub enum Alphabet {
    Unicode,
    UnicodeIgnoreCase,
    Ascii,
    AsciiIgnoreCase,
    Bytes,
}

impl Alphabet {
    /// A str spelling and a runtime str with the same flags must agree.
    pub fn text(bits: i64) -> Self {
        match (bits & flags::ASCII != 0, bits & flags::IGNORECASE != 0) {
            (false, false) => Self::Unicode,
            (false, true) => Self::UnicodeIgnoreCase,
            (true, false) => Self::Ascii,
            (true, true) => Self::AsciiIgnoreCase,
        }
    }

    fn ignores_case(self) -> bool {
        matches!(self, Self::UnicodeIgnoreCase | Self::AsciiIgnoreCase)
    }

    fn ascii(self) -> bool {
        matches!(self, Self::Ascii | Self::AsciiIgnoreCase | Self::Bytes)
    }

    fn scoped(self, flag: char, enable: bool) -> Result<Self, String> {
        if self == Self::Bytes {
            return Err("scoped text modes require a str pattern".into());
        }
        let (ascii, ignore_case) = match flag {
            'a' | 'u' if enable => (flag == 'a', self.ignores_case()),
            'i' => (self.ascii(), enable),
            _ => return Err("cannot turn off a text alphabet".into()),
        };
        Ok(match (ascii, ignore_case) {
            (false, false) => Self::Unicode,
            (false, true) => Self::UnicodeIgnoreCase,
            (true, false) => Self::Ascii,
            (true, true) => Self::AsciiIgnoreCase,
        })
    }
}

struct Escapes {
    alphabet: Alphabet,
    bracketed_word: bool,
}

/// Translate a Python pattern with its byte and Unicode escape rules.
pub fn translate_pattern(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    dotall: bool,
    literal_guards: bool,
) -> Result<FixedPattern, String> {
    translate_pattern_with_line_mode(pattern, verbose, alphabet, dotall, literal_guards, false)
}

/// Translate a Python pattern with the matcher's line mode for zero-width anchors.
pub fn translate_pattern_with_line_mode(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    dotall: bool,
    literal_guards: bool,
    multiline: bool,
) -> Result<FixedPattern, String> {
    compile_pattern_with_line_mode(
        pattern,
        verbose,
        alphabet,
        dotall,
        literal_guards,
        multiline,
    )
    .map(|(checked, ..)| checked)
}

/// Build a Python matcher once when its source is only known at runtime.
/// Both literal and runtime callers must use the same validation, flag
/// normalization, capture checks and engine resource limits.
pub fn compile_pattern_with_line_mode(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    dotall: bool,
    literal_guards: bool,
    multiline: bool,
) -> Result<(FixedPattern, Hir, Regex), String> {
    compile_fixed(
        pattern,
        verbose,
        alphabet,
        dotall,
        if literal_guards {
            Assertions::Text
        } else {
            Assertions::Reject
        },
        multiline,
    )
}

/// Compile a substitution with the same assertion rules as other text searches.
pub fn translate_substitution(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    multiline: bool,
) -> Result<FixedPattern, String> {
    translate_substitution_with_flags(pattern, verbose, alphabet, multiline, false)
}

/// Keep dot semantics consistent for fixed searches and substitutions.
pub fn translate_substitution_with_flags(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    multiline: bool,
    dotall: bool,
) -> Result<FixedPattern, String> {
    translate_pattern_with_line_mode(pattern, verbose, alphabet, dotall, true, multiline)
}

fn compile_fixed(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    dotall: bool,
    assertions: Assertions,
    multiline: bool,
) -> Result<(FixedPattern, Hir, Regex), String> {
    let mut parsed = regular_pattern(pattern, verbose, alphabet, dotall, assertions, multiline)?;
    // Serialize the outer flag into the engine source so analysis,
    // capture programs and runtime reconstruction share dot semantics.
    // Scoped (?-s:...) groups can still turn it off within the pattern.
    if dotall {
        parsed.source.insert_str(0, "(?s)");
    }
    // ASCII folding expands individual atoms. Unicode folding also needs the
    // engine's case-insensitive mode for both analysis and execution.
    if alphabet == Alphabet::UnicodeIgnoreCase {
        parsed.source.insert_str(0, "(?i)");
    }
    fixed_pattern(parsed, alphabet == Alphabet::Bytes, multiline)
}

/// Keep the validated engine for a pattern first encountered at runtime.
pub fn compile_text(pattern: &str, verbose: bool) -> Result<(FixedPattern, Hir, Regex), String> {
    compile_pattern_with_line_mode(pattern, verbose, Alphabet::Unicode, false, true, false)
}

#[derive(Clone, Copy, PartialEq)]
enum Assertions {
    Reject,
    Text,
    ValidateOnly,
}

/// Check that constructing an unread pattern cannot raise or emit a warning.
/// The token stream here must never be used as a matcher.
pub fn valid_unused_pattern(pattern: &str, verbose: bool, alphabet: Alphabet) -> bool {
    regular_pattern(
        pattern,
        verbose,
        alphabet,
        false,
        Assertions::ValidateOnly,
        false,
    )
    .and_then(|parsed| fixed_hir(&parsed.source, false, false))
    .is_ok()
}

/// Translate a regular Python pattern, preserving its declared capture slots.
fn regular_pattern(
    pattern: &str,
    verbose: bool,
    alphabet: Alphabet,
    dotall: bool,
    assertions: Assertions,
    multiline: bool,
) -> Result<TokenizedPattern, String> {
    let mut parsed = tokenize(pattern, verbose, alphabet, dotall, assertions, multiline)?;
    parsed.source = preserve_zero_repeat_groups(parsed.source)?;
    Ok(parsed)
}

/// Fixed regex lowering cannot execute Python warning filters.
pub const NEEDS_CLASS_WARNING: &str = "ambiguous character class requires runtime warning handling";

struct GroupState {
    alphabet: Alphabet,
    backtrack: bool,
    dotall: bool,
    verbose: bool,
}

fn skip_comment(input: &mut impl Iterator<Item = char>) -> Result<(), String> {
    // The closing parenthesis must be unescaped, even inside verbose patterns.
    loop {
        match input.next() {
            Some(')') => return Ok(()),
            Some('\\') => {
                input.next().ok_or("bad escape (end of pattern)")?;
            }
            Some(_) => {}
            None => return Err("missing ), unterminated comment".into()),
        }
    }
}

/// Translation and capture information produced in one pass over the Python spelling.
struct TokenizedPattern {
    pub source: String,
    verbose: bool,
    lookahead: bool,
    pub groups: Vec<Option<String>>,
}

fn tokenize(
    pattern: &str,
    mut verbose: bool,
    alphabet: Alphabet,
    mut dotall: bool,
    assertions: Assertions,
    multiline: bool,
) -> Result<TokenizedPattern, String> {
    let mut escapes = Escapes {
        alphabet,
        bracketed_word: false,
    };
    let mut modes = vec![(0, alphabet)];
    let mut input = Input::new(pattern);
    let mut output = String::new();
    let mut groups = vec![None]; // Group zero is the whole match.
    let mut can_repeat = false;
    let mut last_was_repeat = false;
    let mut may_backtrack = false;
    let mut outer_prefixes = Vec::new();
    let mut lookahead = false;
    while let Some(c) = next_token(&mut input, verbose)? {
        if lookahead && outer_prefixes.is_empty() {
            return Err("positive lookahead must end the pattern".into());
        }
        let previous_repeat = std::mem::take(&mut last_was_repeat);
        match c {
            '(' => {
                let extension = input.next_if_eq(&'?').is_some();
                if extension && input.next_if_eq(&'#').is_some() {
                    skip_comment(&mut input)?;
                    last_was_repeat = previous_repeat;
                    continue;
                }
                if assertions == Assertions::Text
                    && escapes.alphabet != Alphabet::UnicodeIgnoreCase
                    && extension
                    && input.next_if_eq(&'!').is_some()
                {
                    guarded_class(&mut input, &mut output, verbose, &mut escapes)?;
                    // A following quantifier would repeat the consumed class alone.
                    can_repeat = false;
                    continue;
                }
                // A standalone (?x) may follow only earlier global flags and ignored layout.
                if extension && input.clone().take(2).eq(['x', ')']) {
                    if !output.is_empty() {
                        return Err("global flags not at the start of the expression".into());
                    }
                    input.next();
                    input.next();
                    verbose = true;
                    continue;
                }
                let group = GroupState {
                    alphabet: escapes.alphabet,
                    backtrack: may_backtrack,
                    dotall,
                    verbose,
                };
                may_backtrack = false;
                output.push('(');
                if extension {
                    // Matching the suffix together with the prefix preserves
                    // branch choice and greedy retries such as a+(?=a).
                    if assertions == Assertions::Text
                        && outer_prefixes.is_empty()
                        && input.next_if_eq(&'=').is_some()
                    {
                        lookahead = true;
                        write!(output, "?P<{HIDDEN_SUFFIX}>").unwrap();
                    } else if input.next_if_eq(&':').is_some()
                        || (assertions == Assertions::ValidateOnly
                            && input.next_if(|c| matches!(c, '!' | '=')).is_some())
                    {
                        output.push_str("?:");
                    } else if matches!(input.peek(), Some('a' | 'u' | 'i' | 's' | 'x' | '-')) {
                        let enable = input.next_if_eq(&'-').is_none();
                        let flag = input.next().ok_or("expected scoped flag")?;
                        if input.next() != Some(':') {
                            return Err("expected a single scoped flag".into());
                        }
                        let opener = match flag {
                            'x' => {
                                verbose = enable;
                                "?:"
                            }
                            's' => {
                                dotall = enable;
                                if enable { "?s:" } else { "?-s:" }
                            }
                            'a' | 'u' | 'i' => {
                                let parent = escapes.alphabet;
                                let next = parent.scoped(flag, enable)?;
                                if next != parent {
                                    escapes.alphabet = next;
                                    modes.push((output.len(), next));
                                }
                                // Only Unicode ignorecase uses the engine's fold.
                                // Even under ASCII, text dot and negated classes consume scalars.
                                match (parent, next) {
                                    (Alphabet::UnicodeIgnoreCase, n) if n != parent => "?-i:",
                                    (p, Alphabet::UnicodeIgnoreCase) if p != next => "?i:",
                                    _ => "?:",
                                }
                            }
                            _ => return Err("unsupported scoped flag".into()),
                        };
                        output.push_str(opener);
                    } else if input.next_if_eq(&'>').is_some() {
                        atomic_delimited(&mut input, &mut output, dotall, verbose, &mut escapes)?;
                        may_backtrack = group.backtrack;
                        can_repeat = true;
                        continue;
                    } else if input.next_if_eq(&'P').is_some() && input.next_if_eq(&'<').is_some() {
                        let spelling = input.chars.as_str();
                        let start = input.position;
                        let name = loop {
                            let first = input.position == start;
                            match input.next() {
                                Some('>') if !first => {
                                    let end = spelling.len() - input.chars.as_str().len() - 1;
                                    break &spelling[..end];
                                }
                                Some(c)
                                    if c == '_'
                                        || c.is_ascii_alphabetic()
                                        || !first && c.is_ascii_digit() => {}
                                _ => return Err("expected an ASCII Python capture name".into()),
                            }
                        };
                        write!(output, "?P<{name}>").unwrap();
                        groups.push(Some(name.to_owned()));
                    } else {
                        return Err("unsupported regex group, assertion, or inline flag".into());
                    }
                } else {
                    groups.push(None);
                }
                outer_prefixes.push(group);
                can_repeat = false;
                continue;
            }
            '|' => {
                // regex-syntax factors identical prefixes. Moving a repetition
                // or nested choice before the branch can change the first match.
                // An empty character class is an unreachable branch that keeps
                // these alternatives separate without adding a capture.
                if let Some(group) = outer_prefixes.last_mut() {
                    group.backtrack = true;
                }
                output.push('|');
                if may_backtrack {
                    output.push_str("[0&&1]|");
                }
                may_backtrack = false;
                can_repeat = false;
                continue;
            }
            ')' => {
                if let Some(group) = outer_prefixes.pop() {
                    may_backtrack |= group.backtrack;
                    dotall = group.dotall;
                    verbose = group.verbose;
                    if escapes.alphabet != group.alphabet {
                        escapes.alphabet = group.alphabet;
                        modes.push((output.len(), group.alphabet));
                    }
                } else {
                    return Err("unbalanced parenthesis".into());
                }
                output.push(c);
                can_repeat = true;
            }
            '.' | '^' => {
                output.push(c);
                can_repeat = c == '.';
            }
            '$' if multiline => {
                // Literals are escaped, so the runtime can lower this anchor using its line mode.
                output.push('$');
                can_repeat = false;
            }
            '$' if input.peek().is_none()
                || verbose && next_token(&mut input.clone(), true)?.is_none()
                || (!outer_prefixes.is_empty()
                    && input
                        .clone()
                        .eq(std::iter::repeat_n(')', outer_prefixes.len()))) =>
            {
                // Only closing parentheses may follow. The runtime subtracts a
                // hidden final newline from group zero and enclosing captures.
                output.push_str(FINAL_NEWLINE_ANCHOR);
                can_repeat = false;
            }
            '$' => return Err("the $ anchor is supported only at the end of a pattern".into()),
            '[' => {
                parse_class(&mut input, &mut output, &mut escapes)?;
                can_repeat = true;
            }
            '\\' => {
                let kind = escaped(&mut input, &mut output, false, &mut escapes)?;
                can_repeat = kind != Escape::Anchor;
            }
            '{' if !starts_counted_repeat(input.clone()) => {
                literal(&mut output, c);
                can_repeat = true;
            }
            '*' | '+' | '?' | '{' => {
                may_backtrack = true;
                output.push(c);
                if c == '{' {
                    let lo = if input.peek() == Some(',') {
                        output.push('0');
                        0
                    } else {
                        count(&mut input, &mut output)?
                            .ok_or("expected a compact regex repetition count")?
                    };
                    let hi = if input.next_if_eq(&',').is_some() {
                        output.push(',');
                        count(&mut input, &mut output)?.unwrap_or(u32::MAX)
                    } else {
                        lo
                    };
                    if input.next_if_eq(&'}').is_none() {
                        return Err("expected a compact regex repetition count".into());
                    }
                    if hi < lo {
                        return Err(syntax_error(
                            &input,
                            "min repeat greater than max repeat".into(),
                        ));
                    }
                    output.push('}');
                }
                if !can_repeat {
                    let message = if previous_repeat {
                        "multiple repeat"
                    } else {
                        "nothing to repeat"
                    };
                    return Err(syntax_error(&input, message.into()));
                }
                // Modifiers must be adjacent even in verbose mode.
                if input.next_if_eq(&'?').is_some() {
                    output.push('?');
                }
                can_repeat = false;
                last_was_repeat = true;
                continue;
            }
            c => {
                literal(&mut output, c);
                can_repeat = true;
            }
        }
    }
    if escapes.bracketed_word {
        return Err(
            "case-insensitive Unicode word sets inside bracket expressions are unsupported".into(),
        );
    }
    let casefold = modes.iter().any(|(_, mode)| mode.ignores_case());
    if casefold {
        output = casefold::scoped(&output, &modes)?;
    }
    Ok(TokenizedPattern {
        verbose,
        lookahead,
        source: output,
        groups,
    })
}

/// Parse the native matcher source with the indicated Python subject and line mode.
pub fn fixed_hir(
    source: &str,
    bytes: bool,
    multiline: bool,
) -> Result<regex_syntax::hir::Hir, String> {
    regex_syntax::ParserBuilder::new()
        .unicode(!bytes)
        .utf8(!bytes)
        .multi_line(multiline)
        .build()
        .parse(source)
        .map_err(|e| e.to_string())
}

/// Apply the same engine limit at compile time and at runtime.
pub fn build_engine(hir: &Hir, bytes: bool) -> Result<Regex, String> {
    Regex::builder()
        .configure(
            Regex::config()
                .utf8_empty(!bytes)
                .nfa_size_limit(Some(10 << 20)),
        )
        .build_from_hir(hir)
        .map_err(|err| match err.size_limit() {
            Some(limit) => format!("Compiled regex exceeds size limit of {limit} bytes."),
            None => err.to_string(),
        })
}

impl TokenizedPattern {
    /// Verify that a matcher's visible captures still have their Python indices and names.
    pub fn check_capture_names<'a>(
        &'a self,
        names: impl Iterator<Item = Option<&'a str>>,
    ) -> Result<(), String> {
        if names
            .filter(|name| *name != Some(HIDDEN_SUFFIX))
            .eq(self.groups.iter().map(Option::as_deref))
        {
            Ok(())
        } else {
            Err("regex optimization would change the Python capture groups".into())
        }
    }
}

/// Empty matches at an absolute end require one final scan. A Python
/// dollar may also stop before the very last LF, where a retry need only
/// consider matches consuming that single byte. Interior empty matches
/// would require a general non-empty retry at the same starting position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MatchProgress {
    Consuming,
    Terminal,
    Unrestricted,
}

pub fn match_progress(hir: &Hir) -> MatchProgress {
    if !may_match_empty(hir) {
        MatchProgress::Consuming
    } else if empty_path(hir, true) {
        MatchProgress::Unrestricted
    } else {
        MatchProgress::Terminal
    }
}

fn may_match_empty(hir: &Hir) -> bool {
    empty_path(hir, false)
}

/// An impossible branch can make the minimum length unknown. Walk
/// alternatives in that case, or when we must distinguish absolute end
/// from a line boundary. Lookaround suffixes require a consuming prefix.
fn empty_path(hir: &Hir, before_end: bool) -> bool {
    if let Some(width) = hir.properties().minimum_len()
        && (width != 0 || !before_end)
    {
        return width == 0;
    }
    let empty = |part: &Hir| empty_path(part, before_end);
    match hir.kind() {
        HirKind::Look(regex_syntax::hir::Look::End) => !before_end,
        HirKind::Empty | HirKind::Look(_) => true,
        HirKind::Class(_) | HirKind::Literal(_) => false,
        HirKind::Capture(group) => empty(&group.sub),
        HirKind::Repetition(repeat) => repeat.min == 0 || empty(&repeat.sub),
        HirKind::Concat(parts) => parts.iter().all(empty),
        HirKind::Alternation(branches) => branches.iter().any(empty),
    }
}

/// Only the start of the hidden suffix is observable. Its alternatives
/// may consume different amounts, but the search resumes at that start.
/// Bound the work per match and keep every Python capture in the prefix.
fn terminal_assertion(hir: &Hir) -> bool {
    fn bounded(hir: &Hir) -> bool {
        // A never-matching class inserted to preserve branch order also
        // makes maximum_len unknown. Check for unbounded repeats directly
        // in that case. Atoms, including impossible classes, are bounded.
        hir.properties().maximum_len().is_some()
            || (!matches!(hir.kind(), HirKind::Repetition(rep) if rep.max.is_none())
                && hir.kind().subs().iter().all(bounded))
    }
    hir.properties().explicit_captures_len() == 0 && bounded(hir)
}

/// Check capture participation and the repetition restrictions of a fixed matcher.
fn fixed_pattern(
    parsed: TokenizedPattern,
    bytes: bool,
    multiline: bool,
) -> Result<(FixedPattern, Hir, Regex), String> {
    let hir = fixed_hir(&parsed.source, bytes, multiline)?;
    if parsed.lookahead {
        let HirKind::Concat(parts) = hir.kind() else {
            return Err("positive lookahead requires a consuming prefix".into());
        };
        let (tail, prefix) = parts.split_last().unwrap();
        if prefix.iter().all(may_match_empty) {
            return Err("positive lookahead requires a consuming prefix".into());
        }
        if !matches!(tail.kind(), HirKind::Capture(group)
            if group.name.as_deref() == Some(HIDDEN_SUFFIX)
                && terminal_assertion(&group.sub))
        {
            return Err("positive lookahead requires a bounded, capture-free suffix".into());
        }
    }
    let mut required = vec![false; parsed.groups.len()];
    required[0] = true;
    let mut nodes = vec![(&hir, true)];
    while let Some((node, always)) = nodes.pop() {
        if let HirKind::Repetition(repeat) = node.kind()
            && repeat.max != Some(1)
            && (may_match_empty(&repeat.sub)
                || repeat.sub.properties().explicit_captures_len() != 0
                    && !matches!(repeat.sub.kind(), HirKind::Capture(c) if c.sub.properties().explicit_captures_len() == 0))
        {
            return Err("repeating a nullable expression or capture is not supported".into());
        }
        let always = match node.kind() {
            HirKind::Capture(capture) => {
                // The hidden suffix is beyond Python's group count.
                if let Some(required) = required.get_mut(capture.index as usize) {
                    *required = always;
                }
                always
            }
            HirKind::Repetition(repeat) => always && repeat.min > 0,
            HirKind::Alternation(_) => false,
            _ => always,
        };
        nodes.extend(node.kind().subs().iter().map(|sub| (sub, always)));
    }
    let engine = build_engine(&hir, bytes)?;
    parsed.check_capture_names(engine.group_info().pattern_names(PatternID::ZERO))?;
    let pattern = FixedPattern {
        verbose: parsed.verbose,
        source: parsed.source,
        progress: match_progress(&hir),
        ascii_repeat: if !bytes && parsed.groups.len() == 1 {
            ascii_repeat(&hir)
        } else {
            None
        },
        groups: parsed
            .groups
            .into_iter()
            .zip(required)
            .map(|(name, required)| Capture { name, required })
            .collect(),
    };
    Ok((pattern, hir, engine))
}

mod replacement;
pub use replacement::{LiteralEdges, replacement};

/// Position in the original Python spelling, before escape expansion.
#[derive(Clone)]
struct Input<'a> {
    chars: std::str::Chars<'a>,
    position: usize,
}

impl<'a> Input<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars(),
            position: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.clone().next()
    }

    fn next_if(&mut self, accept: impl FnOnce(&char) -> bool) -> Option<char> {
        let mut next = self.clone();
        let ch = next.next()?;
        if accept(&ch) {
            *self = next;
            Some(ch)
        } else {
            None
        }
    }

    fn next_if_eq(&mut self, value: &char) -> Option<char> {
        self.next_if(|c| c == value)
    }
}

impl Iterator for Input<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        self.position += 1;
        Some(c)
    }
}

/// Does the text after an unescaped opening brace form a Python repetition count?
/// Only a complete ASCII bound (including an omitted bound in `{,}`) is a quantifier.
fn starts_counted_repeat(input: impl Iterator<Item = char> + Clone) -> bool {
    if !matches!(input.clone().next(), Some('0'..='9' | ',')) {
        return false;
    }
    let mut suffix = input.skip_while(char::is_ascii_digit);
    match suffix.next() {
        Some('}') => true,
        Some(',') => suffix.find(|c| !c.is_ascii_digit()) == Some('}'),
        _ => false,
    }
}

fn count(input: &mut Input<'_>, output: &mut String) -> Result<Option<u32>, String> {
    let digits: String = std::iter::from_fn(|| input.next_if(char::is_ascii_digit)).collect();
    if digits.is_empty() {
        return Ok(None);
    }
    // Python reserves UINT32_MAX to mean unbounded repetition.
    let value = digits
        .parse::<u32>()
        .ok()
        .filter(|&n| n != u32::MAX)
        .ok_or("regex repetition count is too large")?;
    output.push_str(&digits);
    Ok(Some(value))
}

/// Skip ignored VERBOSE layout outside character classes.
fn next_token(input: &mut Input<'_>, verbose: bool) -> Result<Option<char>, String> {
    while let Some(c) = input.next() {
        if !verbose || !(verbose_space(c) || c == '#') {
            return Ok(Some(c));
        }
        if c == '#' {
            while let Some(ch) = input.next() {
                match ch {
                    '\\' => {
                        input.next().ok_or("incomplete regex escape in comment")?;
                    }
                    '\n' => break,
                    _ => {}
                }
            }
        }
    }
    Ok(None)
}

/// A negative choice of single literals directly before one class excludes those
/// characters from the class. Captures and multi-character alternatives need a real assertion.
fn guarded_class(
    input: &mut Input<'_>,
    output: &mut String,
    verbose: bool,
    escapes: &mut Escapes,
) -> Result<(), String> {
    let unsupported =
        "negative regex guard requires single literal alternatives followed by a class";
    let mut excluded = String::new();
    loop {
        match next_token(input, verbose)? {
            Some('\\')
                if escaped(input, &mut excluded, false, escapes)?
                    .point()
                    .is_some() => {}
            Some(c) if !r"\.^$*+?{}[]()|".contains(c) => literal(&mut excluded, c),
            _ => return Err(unsupported.into()),
        }
        match next_token(input, verbose)? {
            Some('|') => {}
            Some(')') => break,
            _ => return Err(unsupported.into()),
        }
    }
    output.push('[');
    match next_token(input, verbose)? {
        Some('[') => parse_class(input, output, escapes)?,
        Some('\\') if escaped(input, output, false, escapes)? == Escape::Class => {}
        _ => return Err(unsupported.into()),
    }
    write!(output, "--[{excluded}]]").unwrap();
    Ok(())
}

/// A lazy scan inside an atomic group commits to its first matching delimiter.
/// Removing those characters from the repetition prevents a later suffix from
/// making the engine reconsider that choice, including across newlines under DOTALL.
fn atomic_delimited(
    input: &mut Input<'_>,
    output: &mut String,
    dotall: bool,
    verbose: bool,
    escapes: &mut Escapes,
) -> Result<(), String> {
    if !['.', '*', '?'].into_iter().all(|c| input.next() == Some(c)) {
        return Err("unsupported atomic regex group".into());
    }
    let mut delimiter = String::new();
    match input.next() {
        Some('[') => parse_class(input, &mut delimiter, escapes)?,
        Some('\\') => {
            // The delimiter also appears inside a negated class in the lowered scan.
            let word_delimiter = matches!(input.peek(), Some('w' | 'W'));
            if escaped(input, &mut delimiter, word_delimiter, escapes)? == Escape::Anchor {
                return Err("an atomic scan delimiter must consume a character".into());
            }
        }
        Some(c) if !".^$*+?{}()|".contains(c) && !(verbose && (verbose_space(c) || c == '#')) => {
            literal(&mut delimiter, c);
        }
        _ => return Err("expected a single-character delimiter in an atomic regex group".into()),
    }
    if input.next() != Some(')') {
        return Err("unsupported atomic regex group".into());
    }
    let newline = if dotall { "" } else { r"\n" };
    write!(output, "?:[^{delimiter}{newline}]*{delimiter})").unwrap();
    Ok(())
}

fn verbose_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// Emitting punctuation as a scalar prevents Rust-only syntax from appearing
/// when Python literal characters become adjacent after comment removal.
fn literal(output: &mut String, c: char) {
    if c.is_alphanumeric() || c == '_' {
        output.push(c);
    } else {
        write!(output, "\\x{{{:x}}}", c as u32).unwrap();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Escape {
    Literal(u32),
    Class,
    Anchor,
}

impl Escape {
    fn point(self) -> Option<u32> {
        match self {
            Self::Literal(value) => Some(value),
            _ => None,
        }
    }
}

/// CPython fetches the following token before reporting an error in the current operand.
fn syntax_error(input: &Input<'_>, message: String) -> String {
    if input.clone().eq(['\\']) {
        "bad escape (end of pattern)".into()
    } else {
        message
    }
}

/// Consume a Python pattern octal and emit one scalar (or one octet in a bytes pattern).
/// Outside a class, a nonzero escape with fewer than three octal digits is a group reference.
fn push_octal_escape(
    input: &mut Input<'_>,
    output: &mut String,
    in_class: bool,
) -> Result<Option<char>, String> {
    let Some(first @ '0'..='7') = input.peek() else {
        return Ok(None);
    };
    let mut digits = input.clone();
    let mut value = 0u16;
    let mut count = 0;
    while count < 3
        && let Some(c) = digits.next_if(|c| matches!(c, '0'..='7'))
    {
        value = value * 8 + (c as u16 - u16::from(b'0'));
        count += 1;
    }
    if !in_class && first != '0' && count < 3 {
        return Ok(None);
    }
    if value > 0xff {
        return Err(syntax_error(
            &digits,
            format!(r"octal escape value \{value:o} outside of range 0-0o377"),
        ));
    }
    *input = digits;
    write!(output, r"\x{value:02x}").unwrap();
    Ok(Some(char::from(value as u8)))
}

fn escaped(
    input: &mut Input<'_>,
    output: &mut String,
    in_class: bool,
    escapes: &mut Escapes,
) -> Result<Escape, String> {
    if let Some(value) = push_octal_escape(input, output, in_class)? {
        return Ok(Escape::Literal(u32::from(value)));
    }
    let c = input.next().ok_or("incomplete regex escape")?;
    let ascii = escapes.alphabet.ascii();
    if ascii && let Some(class) = ascii_class(c) {
        output.push_str(class);
        return Ok(Escape::Class);
    }
    let value = match c {
        'b' | 'B' if ascii && !in_class => {
            output.push_str(if c == 'b' { r"(?-u:\b)" } else { r"(?-u:\B)" });
            return Ok(Escape::Anchor);
        }
        'w' | 'W' => {
            // Python uses Unicode letters, numbers and the literal underscore.
            // Rust's shorthand additionally includes marks, connector characters,
            // and join controls, all of which Python treats as non-word.
            let protect_word = escapes.alphabet == Alphabet::UnicodeIgnoreCase && !in_class;
            if protect_word {
                output.push_str("(?-i:");
            }
            escapes.bracketed_word |= in_class && escapes.alphabet.ignores_case();
            output.push_str(if c == 'w' {
                r"[\p{L}\p{N}_]"
            } else {
                r"[^\p{L}\p{N}_]"
            });
            if protect_word {
                output.push(')');
            }
            return Ok(Escape::Class);
        }
        'd' | 'D' => {
            output.push_str(if c == 'd' { r"\p{Nd}" } else { r"\P{Nd}" });
            return Ok(Escape::Class);
        }
        's' | 'S' => {
            output.push('[');
            if c == 'S' {
                output.push('^');
            }
            output.push_str(SPACE);
            output.push(']');
            return Ok(Escape::Class);
        }
        'A' | 'Z' | 'z' if !in_class => {
            output.push_str(if c == 'A' { r"\A" } else { r"\z" });
            return Ok(Escape::Anchor);
        }
        'a' => '\x07',
        'b' if in_class => '\x08',
        't' => '\t',
        'n' => '\n',
        'v' => '\x0b',
        'f' => '\x0c',
        'r' => '\r',
        'N' => named::named_scalar(input, escapes.alphabet == Alphabet::Bytes)?,
        'u' | 'U' if escapes.alphabet == Alphabet::Bytes => {
            return Err(syntax_error(input, format!(r"bad escape \{c}")));
        }
        'x' | 'u' | 'U' => {
            let digits = match c {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            let operand = input.clone();
            let mut result = 0u32;
            for count in 0..digits {
                let Some(digit) = input.next_if(char::is_ascii_hexdigit) else {
                    let prefix: String = operand.take(count).collect();
                    return Err(syntax_error(
                        input,
                        format!(r"incomplete escape \{c}{prefix}"),
                    ));
                };
                result = result * 16 + digit.to_digit(16).unwrap();
            }
            if result > 0x10ffff {
                let value: String = operand.take(digits).collect();
                return Err(syntax_error(input, format!(r"bad escape \{c}{value}")));
            }
            if c == 'x' {
                // The same escape denotes a scalar in text and a single octet in bytes.
                write!(output, "\\x{result:02x}").unwrap();
                return Ok(Escape::Literal(result));
            }
            char::from_u32(result).ok_or("regex escape is not a Unicode scalar")?
        }
        c if !c.is_ascii_alphanumeric() => c,
        _ => {
            return Err(syntax_error(input, format!(r"bad escape \{c}")));
        }
    };
    literal(output, value);
    Ok(Escape::Literal(u32::from(value)))
}

fn parse_class(
    input: &mut Input<'_>,
    output: &mut String,
    escapes: &mut Escapes,
) -> Result<(), String> {
    output.push('[');
    if input.peek() == Some('[') {
        return Err(NEEDS_CLASS_WARNING.into());
    }
    if input.next_if_eq(&'^').is_some() {
        output.push('^');
    }
    let mut first = true;
    // Only a standalone atom can begin a range. Once both endpoints are
    // consumed, a following hyphen starts a new atom and is literal.
    let mut left_atom = None;
    let mut range_start = None;
    while let Some(c) = input.next() {
        if c == ']' && !first {
            output.push(']');
            return Ok(());
        }
        if !first
            && range_start.is_none()
            && input.peek() == Some(c)
            && matches!(c, '-' | '&' | '|' | '~')
        {
            return Err(NEEDS_CLASS_WARNING.into());
        }
        if c == '-' && left_atom.is_some() && input.peek() != Some(']') {
            output.push('-');
            range_start = left_atom.take();
            continue;
        }
        let mut second = None;
        let value = if c == '\\' {
            second = input.peek();
            escaped(input, output, true, escapes)?.point()
        } else {
            literal(output, c);
            Some(u32::from(c))
        };
        if let Some((low, left, extra)) = range_start.take() {
            if !matches!((low, value), (Some(low), Some(high)) if low <= high) {
                // Python's tokenizer reads one token past the right endpoint.
                if input.peek() == Some('\\') && input.clone().nth(1).is_none() {
                    return Err("incomplete regex escape".into());
                }
                let range: String = std::iter::once(left)
                    .chain(extra)
                    .chain(['-', c])
                    .chain(second)
                    .collect();
                return Err(format!("bad character range {range}"));
            }
        } else {
            left_atom = Some((value, c, second));
        }
        first = false;
    }
    Err("unclosed regex character class".into())
}

#[cfg(test)]
mod tests {
    use super::translate;
    use regex::Regex;

    #[test]
    fn nullability_survives_impossible_alternatives() {
        for (source, nullable) in [
            ("a?|b", true),
            ("^(a+|b)?$", true),
            (r"^(|.*[#:}*].*|LIBVIRT_.*)\n?", true),
            ("a+|b", false),
            ("(a?|b)c", false),
            ("(?:a+|b)+", false),
        ] {
            let pattern = translate(source, false).unwrap();
            assert_eq!(
                pattern.progress != super::MatchProgress::Consuming,
                nullable,
                "{source}"
            );
        }
        assert!(translate("(?:a?|b)+", false).is_err());
    }

    #[test]
    fn only_absolute_end_can_dominate_all_empty_paths() {
        use super::MatchProgress::{Consuming, Terminal, Unrestricted};
        for (source, progress) in [
            ("$", Terminal),
            (r"(\Z)", Terminal),
            (r"^(a+|b)?$", Terminal),
            (r"(.*?(?:\r\n|\n|\r|$))", Terminal),
            (r"($)", Terminal),
            (r"(a?|\Z)", Unrestricted),
            (r"(a?|\Z)b", Consuming),
            (r"a?|b$", Unrestricted),
            (r"a(?=\Z)", Consuming),
        ] {
            assert_eq!(
                translate(source, false).unwrap().progress,
                progress,
                "{source}"
            );
        }
        assert_eq!(
            super::translate_pattern_with_line_mode(
                "a*$",
                false,
                super::Alphabet::Unicode,
                false,
                true,
                true
            )
            .unwrap()
            .progress,
            Unrestricted
        );
    }

    #[test]
    fn packed_match_bits_preserve_lane_order() {
        let ranges = [(b'a', 0); 3];
        for low in 0..=u16::MAX {
            let mask = u32::from(low) | (u32::from(!low) << 16);
            let block = std::array::from_fn(|i| if mask & (1 << i) != 0 { b'a' } else { b'!' });
            let flags = block.map(|b| if b == b'a' { u8::MAX } else { 0 });
            assert_eq!(super::block_mask(&block, &ranges), mask);
            assert_eq!(super::portable_mask(&flags), mask);
        }
    }

    #[test]
    fn byte_class_blocks_preserve_boundaries() {
        use super::ByteRuns;

        let cases: &[&[(u8, u8)]] = &[
            &[],
            &[(0, 255)],
            &[(255, 255)],
            &[(0, 31), (125, 129), (240, 255)],
            &[(0, 1), (3, 7), (33, 65), (240, 255)],
        ];
        for &ranges in cases {
            let mut members = [0; 256];
            for &(first, last) in ranges {
                members[usize::from(first)..=usize::from(last)].fill(17);
            }
            let (inside, outside): (Vec<_>, _) =
                (0..=255u8).partition(|&b| members[usize::from(b)] != 0);
            let mut bytes = Vec::new();
            for len in [1, 7, 8, 9, 31, 32, 33, 39, 40, 41, 63, 64, 65, 255] {
                for pool in [&outside, &inside] {
                    bytes.extend(pool.iter().copied().cycle().take(len));
                }
            }
            for offset in 0..=bytes.len() {
                let tail = &bytes[offset..];
                let mut runs = ByteRuns::new(&members, tail.len());
                let mut cursor = 0;
                while let Some(skip) = tail[cursor..]
                    .iter()
                    .position(|&b| members[usize::from(b)] != 0)
                {
                    let start = cursor + skip;
                    let len = tail[start..]
                        .iter()
                        .take_while(|&&b| members[usize::from(b)] != 0)
                        .count();
                    cursor = start + len;
                    assert_eq!(runs.next(tail), Some(start..cursor));
                }
                assert_eq!(runs.next(tail), None);
            }
        }
    }

    #[test]
    fn dotall_survives_translation_and_respects_scoped_flags() {
        use super::{Alphabet::Unicode, translate_pattern, translate_substitution_with_flags};
        for (source, newline) in [("a.b", true), ("a(?-s:.)b", false), ("a[.]b", false)] {
            for translated in [
                translate_pattern(source, false, Unicode, true, true).unwrap(),
                translate_substitution_with_flags(source, false, Unicode, false, true).unwrap(),
            ] {
                let compiled = Regex::new(&translated.source).unwrap();
                assert!(compiled.is_match("a.b"));
                assert_eq!(compiled.is_match("a\nb"), newline, "{source}");
            }
        }
        let ordinary = translate_pattern("a.b", false, Unicode, false, true).unwrap();
        assert!(!Regex::new(&ordinary.source).unwrap().is_match("a\nb"));
    }

    #[test]
    fn escape_errors_observe_source_order_and_token_boundaries() {
        for (pattern, message) in [
            (r"\N{LF}[\u1fZ]", r"incomplete escape \u1f"),
            (r"[\U0011FFab]", r"bad escape \U0011FFab"),
            (r"[\8]", r"bad escape \8"),
            (r"a{3,2}\xZ", "min repeat greater than max repeat"),
            (r"\x１", r"incomplete escape \x"),
            (r"\xF\", "bad escape (end of pattern)"),
            (r"\xFz\", r"incomplete escape \xF"),
            (r"\400\", "bad escape (end of pattern)"),
            (r"a**\N{BAD}", "multiple repeat"),
            (r"a*?(?#ignored)*\N{BAD}", "multiple repeat"),
            (r"^{2}\N{BAD}", "nothing to repeat"),
            (r"\N{LF}**\", "bad escape (end of pattern)"),
        ] {
            let actual = translate(pattern, false).err().unwrap();
            assert_eq!(actual, message, "{pattern}");
        }
    }

    #[test]
    fn scoped_text_modes_restore_classes_and_case_equivalents() {
        use super::{Alphabet::*, translate_pattern};

        for (mode, pattern, yes, no) in [
            (
                UnicodeIgnoreCase,
                r"é(?a:(?P<letter>[a-z])(?u:\w))(?-i:I)[a-z]",
                "éAéIı",
                "éKéIı",
            ),
            (AsciiIgnoreCase, r"(?u:[a-z])(?a:[a-z])[^a-z]", "KKı", "KKı"),
            (Unicode, r"(?a:(?i:[^\x69])(?i:i))(?i:i)i", "İIıi", "iIıi"),
            (UnicodeIgnoreCase, r"(?a:(?u:ſ)ſ).", "Sſé", "SSé"),
            (Unicode, r"(?a:\w(?u:\w)\W).", "aéé🌍", "ééé🌍"),
            (UnicodeIgnoreCase, r"(?-i:I)(?a:\x6b)\u0130", "IKı", "ıKı"),
        ] {
            let translated = translate_pattern(pattern, false, mode, false, true).unwrap();
            let regex = regex::Regex::new(&format!(r"\A(?:{})\z", translated.source)).unwrap();
            assert!(regex.is_match(yes), "{pattern} on {yes}");
            assert!(!regex.is_match(no), "{pattern} on {no}");
        }
        for pattern in [r"(?-a:a)", r"(?au:a)"] {
            assert!(
                translate_pattern(pattern, false, Unicode, false, false).is_err(),
                "{pattern}"
            );
        }
        assert!(translate_pattern(r"(?u:.)", false, Bytes, false, false).is_err());
        // Folding the expanded word set would also match U+0345.
        assert!(translate_pattern(r"[\w._-]", false, UnicodeIgnoreCase, false, false).is_err());
        assert!(translate_pattern(r"[\W]", false, UnicodeIgnoreCase, false, false).is_err());
    }

    #[test]
    fn lookahead_validation_cannot_escape_into_a_matcher() {
        use super::{Alphabet::Unicode, valid_unused_pattern};

        for pattern in ["a(?!bc)", "(?=z)z", "([a-z](?!--))*"] {
            assert!(valid_unused_pattern(pattern, false, Unicode));
            assert!(translate(pattern, false).is_err());
        }
        for pattern in ["a(?!bc", "(?=a**)", "(?![z-a])", "(?![a&&b])"] {
            assert!(!valid_unused_pattern(pattern, false, Unicode));
        }
    }

    #[test]
    fn consuming_text_patterns_hide_a_terminal_lookahead() {
        use super::{Alphabet::Unicode, translate_substitution};

        let parse = |source| translate_substitution(source, false, Unicode, false);
        let literal = parse("a(?=b)").unwrap();
        assert!(super::collection(&literal, true, false).is_none());
        assert!(super::collection(&literal, false, false).is_none());
        for source in [
            r"([A-Z])(?=[A-Z][a-z])",
            r"(?P<head>a+)(?=a)",
            r"(x)(?=(?:a|é){2})",
            r"(?P<key>[^/]+)(?=/|\Z)",
            r"(a)(?=\Z|[éx])",
            r"(a)(?=é|ab)",
            r"(a)(?=x|yy|\Z)",
            r"(\r)(?=\n?\Z)",
            r"(xy)(?=zz?|é|\Z)",
        ] {
            let pattern = parse(source).unwrap();
            assert_eq!(pattern.groups.len(), 2);
            assert!(super::replacement(r"\2", &pattern.groups).is_err());
            for checked in [
                translate(source, false).unwrap(),
                super::compile_text(source, false).unwrap().0,
            ] {
                assert_eq!(checked.groups.len(), 2);
                assert_eq!(checked.source, pattern.source);
            }
        }
        for source in [
            "(?=a)",
            "a*(?=b)",
            "a(?=b)c",
            "a(?=b)+",
            "a(?=b+)",
            "a(?=(b))",
            "(a(?=b))",
            "a|b(?=c)",
            "a(?=b)(?=c)",
            r"a(?=x+|\Z)",
            r"a(?=x?|y+|\Z)",
            r"a(?=(x)|\Z)",
        ] {
            assert!(parse(source).is_err(), "{source}");
            assert!(translate(source, false).is_err(), "{source}");
            assert!(super::compile_text(source, false).is_err(), "{source}");
        }
    }

    #[test]
    fn subtracts_single_literal_guards_from_consuming_classes() {
        let opts = r"(?P<option>(?:(?!=|:)\S)*(?:\s+(?:(?!=|:)\S)+)*)
                     \s*(?P<vi>=|:)\s*(?P<value>.*)$";
        let regex = Regex::new(&translate(opts, true).unwrap().source).unwrap();
        let caps = regex.captures("two words : =value").unwrap();
        assert_eq!(
            (&caps["option"], &caps["vi"], &caps["value"]),
            ("two words", ":", "=value")
        );
        let spaced = r"(?:(?! \# |  # a second excluded literal
                         \| ) [^!])+";
        let regex = Regex::new(&translate(spaced, true).unwrap().source).unwrap();
        let runs: Vec<_> = regex.find_iter("a#b|c!d").map(|m| m.as_str()).collect();
        assert_eq!(runs, ["a", "b", "c", "d"]);
        for (ascii, expected) in [(false, "a"), (true, "a\u{1c}b\u{a0}c")] {
            let pattern =
                super::translate_with_flags(r"(?:(?!\x3a)\S)+", false, ascii, false).unwrap();
            let regex = Regex::new(&pattern.source).unwrap();
            assert_eq!(regex.find("a\u{1c}b\u{a0}c:d").unwrap().as_str(), expected);
        }
        for unsupported in [
            r"(?!ab)\S",
            r"(?!a|)\S",
            r"(?![ab])\S",
            r"(?!(a))\S",
            r"(?!\d)\S",
            r"(?!a)b",
            r"(?!a)\S+",
            r"(?!a)\S {1,2}",
        ] {
            assert!(translate(unsupported, true).is_err(), "{unsupported}");
        }
    }

    #[test]
    fn preserves_verbose_class_contents_and_python_whitespace() {
        let pattern = r"\# \s* E # comment
             (?P<tag>[ #\]]+)";
        let translated = translate(pattern, true).unwrap();
        assert_eq!(
            translated
                .groups
                .iter()
                .map(|g| g.name.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("tag")]
        );
        let regex = Regex::new(&translated.source).unwrap();
        let caps = regex.captures("🌍#\u{1c}\u{85}E #]z").unwrap();
        assert_eq!(&caps["tag"], " #]");
        let regex = Regex::new(&translate(r"[\s][^\s]\S", false).unwrap().source).unwrap();
        assert!(regex.is_match("\u{1f}xé"));
        assert!(!regex.is_match("\u{200b}xé"));
        // Only the six ASCII VERBOSE whitespace characters are ignored.
        assert!(
            Regex::new(&translate("a\u{a0}b", true).unwrap().source)
                .unwrap()
                .is_match("a\u{a0}b")
        );
    }

    #[test]
    fn escaped_newline_inside_verbose_comment_is_still_comment_text() {
        for (slashes, expected) in [(1, "a"), (2, "ab"), (3, "a")] {
            let pattern = format!("a#comment{}{}b", "\\".repeat(slashes), '\n');
            assert_eq!(
                Regex::new(&translate(&pattern, true).unwrap().source)
                    .unwrap()
                    .find("ab")
                    .unwrap()
                    .as_str(),
                expected
            );
        }
        assert!(translate("a#comment\\", true).is_err());
        assert!(translate("(?:){4294967295}", false).is_err());
    }

    #[test]
    fn hyphen_after_a_complete_range_is_literal() {
        for (pattern, expected) in [(r"[a-b-c]", "abc-"), (r"[^a-b-c]", "dx")] {
            let regex = Regex::new(&translate(pattern, false).unwrap().source).unwrap();
            let matched: String = regex.find_iter("abc-dx").map(|m| m.as_str()).collect();
            assert_eq!(matched, expected);
        }
    }

    #[test]
    fn alternatives_keep_priority_over_a_shared_repetition_or_choice() {
        for (pattern, text, expected) in [
            (".*?b|.*?a", "ab", "ab"),
            (".*a|.*b", "ab", "a"),
            ("(?:a|ab)c|(?:a|ab)b", "abc", "abc"),
        ] {
            let compiled = Regex::new(&translate(pattern, false).unwrap().source).unwrap();
            assert_eq!(compiled.find(text).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn atomic_lazy_scans_commit_to_the_first_delimiter() {
        for (pattern, matches, misses) in [
            (r"\A(?>.*?a)b", "zab", "aab"),
            (r"\A(?s:(?>.*?x)y)", "\nxy", "xxy"),
            (r"\A(?s:.)(?>.*?x)y", "\n.xy", "\n\nxy"),
            (r"\A(?>.*?[ab])x", "-ax", "abx"),
            (r"\A(?>.*?\+)x", "-+x", "++x"),
        ] {
            let regex = Regex::new(&translate(pattern, false).unwrap().source).unwrap();
            assert!(regex.is_match(matches));
            assert!(!regex.is_match(misses));
        }
        assert!(translate("(?>.*?a|b)c", false).is_err());
    }

    #[test]
    fn incomplete_counts_leave_the_brace_and_following_pattern_intact() {
        for (pattern, text) in [
            (r"^{\w+}$", "{width}"),
            (r"a{1, 3}", "a{1,3}"),
            (r"a{4294967295x", "a{4294967295x"),
            (r"a{１}", "a{１}"),
            (r"a{{2}", "a{{"),
            (r"{}?", "{"),
        ] {
            let regex = Regex::new(&translate(pattern, true).unwrap().source).unwrap();
            assert_eq!(regex.find(text).unwrap().as_str(), text, "{pattern}");
        }
        for pattern in ["{2}", "a{2,1}", "a*{2}", "a{4294967295}"] {
            assert!(translate(pattern, false).is_err(), "{pattern}");
        }
    }

    #[test]
    fn rejects_semantics_the_engine_does_not_share() {
        for source in [
            r"a$b",
            r"\1",
            r"\b",
            r"(?=a)",
            r"(?P<a>x)(?P=a)",
            r"(?au:a)",
            r"a*+",
            r"a* ?",
            r"((a)?b)+",
            r"(x?)*",
            r"[a&&b]",
            r"[[a]]",
            r"[\s-x]",
            r"[x-\s]",
            r"\uD800",
            r"(?P<1bad>x)",
        ] {
            assert!(translate(source, true).is_err(), "{source}");
        }
        for source in [
            r"\A(ab|c)(?P<maybe>z)?\Z",
            r"[a-z]{2,4}?",
            r"[\-\]]+",
            r"(?P<empty>x*)?",
            r"\w",
            r"[^\W]",
            r"(a)+",
        ] {
            assert!(translate(source, false).is_ok(), "{source}");
        }
    }
}
