//! Recover string spellings and code points that the decoded AST does not retain.

/// Search operations shared by the compiler and the immutable text and bytes ABIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Search {
    Find,
    RFind,
    Index,
    RIndex,
    Count,
    StartsWith,
    EndsWith,
}

impl Search {
    pub fn is_affix(self) -> bool {
        matches!(self, Self::StartsWith | Self::EndsWith)
    }
}

/// Method names known to the string checker.
pub const STR_METHODS: &[&str] = &[
    "__add__",
    "__contains__",
    "__eq__",
    "__getitem__",
    "__hash__",
    "__str__",
    "__format__",
    "__mod__",
    "__ne__",
    "__repr__",
    "__rmod__",
    "capitalize",
    "casefold",
    "center",
    "count",
    "encode",
    "endswith",
    "expandtabs",
    "find",
    "format",
    "format_map",
    "index",
    "isalnum",
    "isascii",
    "isalpha",
    "isdecimal",
    "isdigit",
    "isidentifier",
    "islower",
    "isnumeric",
    "isprintable",
    "isspace",
    "istitle",
    "isupper",
    "join",
    "ljust",
    "lower",
    "lstrip",
    "partition",
    "removeprefix",
    "removesuffix",
    "replace",
    "rfind",
    "rindex",
    "rjust",
    "rpartition",
    "rsplit",
    "rstrip",
    "split",
    "splitlines",
    "startswith",
    "strip",
    "swapcase",
    "title",
    "translate",
    "upper",
    "zfill",
];

/// Original code points rendered as U+FFFD in Ruff's decoded, non-raw string.
/// Non-Unicode escapes (including escaped backslashes) cannot produce a
/// surrogate or U+FFFD. Unknown escapes preserve the escaped character.
pub fn replacements(source: &str) -> impl Iterator<Item = u32> + '_ {
    let mut chars = source.chars();
    std::iter::from_fn(move || {
        loop {
            let mut point = u32::from(chars.next()?);
            if point == u32::from('\\') {
                point = match chars.next()? {
                    introducer @ ('u' | 'U') => {
                        let width = if introducer == 'u' { 4 } else { 8 };
                        let rest = chars.as_str();
                        let hex = rest.get(..width)?;
                        chars = rest[width..].chars();
                        u32::from_str_radix(hex, 16).ok()?
                    }
                    'N' => {
                        let (name, rest) = chars.as_str().strip_prefix('{')?.split_once('}')?;
                        chars = rest.chars();
                        u32::from(unicode_names2::character(name)?)
                    }
                    other => u32::from(other),
                };
            }
            if point == 0xfffd || (0xd800..=0xdfff).contains(&point) {
                return Some(point);
            }
        }
    })
}

/// Recognize the line boundaries used by Python's str.splitlines.
pub fn is_line_boundary(point: u32) -> bool {
    matches!(point, 0x0a..=0x0d | 0x1c..=0x1e | 0x85 | 0x2028 | 0x2029)
}

/// Python also treats the four ASCII information separators as whitespace.
pub fn python_whitespace(value: char) -> bool {
    value.is_whitespace() || matches!(value, '\u{001c}'..='\u{001f}')
}

/// Length of the common literal space/tab prefix of the supplied nonblank lines.
pub fn common_indent<'a>(mut lines: impl Iterator<Item = &'a str>) -> usize {
    let first = lines.next().unwrap_or("");
    let mut margin = &first.as_bytes()[..first.len() - first.trim_start_matches([' ', '\t']).len()];
    for line in lines {
        if margin.is_empty() {
            break;
        }
        let common = margin
            .iter()
            .zip(line.as_bytes())
            .take_while(|(a, b)| a == b)
            .count();
        margin = &margin[..common];
    }
    margin.len()
}

/// CPython expands tabs at eight-character stops, then removes the common
/// margin after the first line. Blank lines and the final newline survive.
pub fn clean_doc(doc: &str) -> String {
    let expanded = flat_python_trivia::expand_tabs(doc);
    let mut lines = expanded.split('\n');
    let first = lines.next().unwrap_or_default().trim_start_matches(' ');
    let margin = lines
        .clone()
        .filter_map(|line| {
            let content = line.trim_start_matches(' ');
            (!content.is_empty()).then_some(line.len() - content.len())
        })
        .min()
        .unwrap_or(0);
    let mut cleaned = first.to_owned();
    for line in lines {
        cleaned.push('\n');
        let indent = line.len() - line.trim_start_matches(' ').len();
        cleaned.push_str(&line[margin.min(indent)..]);
    }
    cleaned
}

/// Select a bucket for three ASCII bytes, ignoring ASCII letter case.
/// The compiler records literal key prefixes and the runtime tests input prefixes.
#[inline]
pub fn ascii_case_prefix_bit(bytes: &[u8]) -> Option<u64> {
    let prefix = bytes.first_chunk::<3>()?;
    if !prefix.is_ascii() {
        return None;
    }
    let [a, b, c] = prefix.map(|byte| u32::from(byte.to_ascii_lowercase()));
    Some(1_u64 << (((a * 31 + b) * 31 + c) & 63))
}
