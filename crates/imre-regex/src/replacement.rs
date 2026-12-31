use super::Capture;

/// Word assertions on the two outside neighbours of an escaped literal.
/// Each side has three cases: no neighbour, a non-word character, or a
/// word character. In particular, (?!\w) also succeeds at end of string,
/// while (?=\W) needs an actual character.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct LiteralEdges(pub u32);

impl LiteralEdges {
    const ABSENT: u32 = 1;
    const NONWORD: u32 = 2;
    const WORD: u32 = 4;
    const ANY: u32 = Self::ABSENT | Self::NONWORD | Self::WORD;

    pub fn parse(left: &str, right: &str) -> Option<Self> {
        let before = match left {
            "" => Self::ANY,
            r"(?<=\w)" => Self::WORD,
            r"(?<=\W)" => Self::NONWORD,
            r"(?<!\w)" => Self::ABSENT | Self::NONWORD,
            r"(?<!\W)" => Self::ABSENT | Self::WORD,
            _ => return None,
        };
        let after = match right {
            "" => Self::ANY,
            r"(?=\w)" => Self::WORD,
            r"(?=\W)" => Self::NONWORD,
            r"(?!\w)" => Self::ABSENT | Self::NONWORD,
            r"(?!\W)" => Self::ABSENT | Self::WORD,
            _ => return None,
        };
        Some(Self(before | (after << 3)))
    }

    pub fn accepts(self, before: Option<bool>, after: Option<bool>) -> bool {
        let bit = |word| match word {
            None => Self::ABSENT,
            Some(false) => Self::NONWORD,
            Some(true) => Self::WORD,
        };
        self.0 & bit(before) != 0 && (self.0 >> 3) & bit(after) != 0
    }
}

/// Encode a literal replacement as UTF-8 runs and capture indices. The high
/// bit distinguishes a group from a byte count, so user text needs no sentinel.
pub fn replacement(template: &str, groups: &[Capture]) -> Result<Vec<u8>, &'static str> {
    let parts = parse_replacement(template, groups)?;
    let mut out = Vec::new();
    for part in parts {
        match part {
            ReplacementPart::Literal(text) => {
                let n = u32::try_from(text.len())
                    .ok()
                    .filter(|&n| n < 1 << 31)
                    .ok_or("replacement literal is too long")?;
                if n != 0 {
                    out.extend(n.to_le_bytes());
                    out.extend_from_slice(text.as_bytes());
                }
            }
            ReplacementPart::Group(index) => out.extend((index as u32 | 1 << 31).to_le_bytes()),
        }
    }
    Ok(out)
}

/// A replacement contains literal runs interspersed with public capture indices.
enum ReplacementPart {
    Literal(String),
    Group(usize),
}

// The replacement tokenizer reads one token ahead. A trailing backslash can
// therefore raise before an invalid group or escape immediately preceding it.
struct Tokens<'a> {
    chars: std::str::Chars<'a>,
    next: Option<(char, bool)>,
}

impl Tokens<'_> {
    fn advance(&mut self) -> Result<Option<(char, bool)>, &'static str> {
        let next = match self.chars.next() {
            Some('\\') => {
                let ch = self.chars.next().ok_or("incomplete replacement escape")?;
                Some((ch, true))
            }
            Some(ch) => Some((ch, false)),
            None => None,
        };
        Ok(std::mem::replace(&mut self.next, next))
    }

    fn take(&mut self, predicate: impl FnOnce(char) -> bool) -> Result<Option<char>, &'static str> {
        if let Some((ch, false)) = self.next
            && predicate(ch)
        {
            self.advance()?;
            Ok(Some(ch))
        } else {
            Ok(None)
        }
    }
}

fn parse_replacement(
    template: &str,
    groups: &[Capture],
) -> Result<Vec<ReplacementPart>, &'static str> {
    let numeric_group = |digits: &str| {
        digits
            .parse::<usize>()
            .ok()
            .filter(|&i| i < groups.len())
            .ok_or("unknown replacement group")
    };
    let mut tokens = Tokens {
        chars: template.chars(),
        next: None,
    };
    tokens.advance()?;
    let mut parts = Vec::new();
    let mut literal = String::new();
    while let Some((escape, escaped)) = tokens.advance()? {
        if !escaped {
            literal.push(escape);
            continue;
        }
        let group = match escape {
            'g' => {
                if tokens.take(|ch| ch == '<')?.is_none() {
                    return Err("expected < in replacement group");
                }

                let mut name = String::new();
                loop {
                    match tokens.advance()? {
                        Some(('>', false)) if !name.is_empty() => break,
                        Some(('>', false)) | None if name.is_empty() => {
                            return Err("unknown replacement group");
                        }
                        Some((ch, escaped)) => {
                            if escaped {
                                name.push('\\');
                            }
                            name.push(ch);
                        }
                        None => {
                            return Err("unterminated replacement group");
                        }
                    }
                }
                if name.bytes().all(|ch| ch.is_ascii_digit()) {
                    numeric_group(&name)?
                } else {
                    groups
                        .iter()
                        .position(|g| g.name.as_deref() == Some(&name))
                        .ok_or("unknown replacement group")?
                }
            }
            '1'..='9' => {
                let mut digits = String::from(escape);
                if let Some(c) = tokens.take(|ch| ch.is_ascii_digit())? {
                    digits.push(c);
                    if digits.bytes().all(|d| (b'0'..=b'7').contains(&d))
                        && let Some(c) = tokens.take(|ch| matches!(ch, '0'..='7'))?
                    {
                        digits.push(c);
                        let octal = u8::from_str_radix(&digits, 8)
                            .map_err(|_| "octal escape exceeds 0o377")?;
                        literal.push(char::from(octal));
                        continue;
                    }
                }
                numeric_group(&digits)?
            }
            '0' => {
                let mut octal = 0;
                for _ in 0..2 {
                    if let Some(c) = tokens.take(|ch| matches!(ch, '0'..='7'))? {
                        octal = octal * 8 + (c as u8 - b'0');
                    }
                }
                literal.push(char::from(octal));
                continue;
            }
            _ => {
                let decoded = match escape {
                    '\\' => '\\',
                    'a' => '\x07',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'v' => '\x0b',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    c if c.is_ascii_alphabetic() => {
                        return Err("invalid replacement escape");
                    }
                    c => {
                        literal.push('\\');
                        c
                    }
                };
                literal.push(decoded);
                continue;
            }
        };
        if parts.is_empty() || !literal.is_empty() {
            parts.push(ReplacementPart::Literal(std::mem::take(&mut literal)));
        }
        parts.push(ReplacementPart::Group(group));
    }
    if parts.is_empty() || !literal.is_empty() {
        parts.push(ReplacementPart::Literal(literal));
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::replacement;

    #[test]
    fn replacement_encodes_named_and_numeric_groups_but_preserves_octal_literals() {
        let pattern = crate::translate(r"(?P<letter>x)", false).unwrap();
        let encode = |text: &str| replacement(text, &pattern.groups);
        assert_eq!(
            encode(r"\g<letter>\1\101").unwrap(),
            [1, 0, 0, 128, 1, 0, 0, 128, 1, 0, 0, 0, b'A']
        );
        for invalid in [r"\g<missing>", r"\2", r"\400", r"\", r"\q"] {
            assert!(encode(invalid).is_err(), "{invalid}");
        }
    }
}
