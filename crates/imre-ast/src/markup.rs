//! Python format-string syntax shared by literal lowering and runtime formatters.
use std::ops::Range;

pub struct Markup {
    pub literal: Range<usize>,
    pub field: Option<Range<usize>>,
    pub spec: Option<Range<usize>>,
    pub conversion: Option<Range<usize>>,
}

impl Markup {
    fn literal(span: Range<usize>) -> Self {
        Self {
            literal: span,
            field: None,
            spec: None,
            conversion: None,
        }
    }
}

pub fn bump(text: &str, pos: &mut usize) -> Option<char> {
    let c = text[*pos..].chars().next()?;
    *pos += c.len_utf8();
    Some(c)
}

/// A doubled brace ends the current literal row. A field and its preceding
/// literal form one row, even when the literal or the field name is empty.
pub fn markup(text: &str, pos: &mut usize) -> Result<Option<Markup>, &'static str> {
    let begin = *pos;
    if begin == text.len() {
        return Ok(None);
    }
    let Some(offset) = text[begin..].find(['{', '}']) else {
        *pos = text.len();
        return Ok(Some(Markup::literal(begin..*pos)));
    };
    let brace = begin + offset;
    let kind = text.as_bytes()[brace];
    *pos = brace + 1;
    if text.as_bytes().get(*pos) == Some(&kind) {
        *pos += 1;
        return Ok(Some(Markup::literal(begin..brace + 1)));
    }
    if kind == b'}' {
        return Err("Single '}' encountered in format string");
    }
    if *pos == text.len() {
        return Err("Single '{' encountered in format string");
    }
    let mut row = Markup::literal(begin..brace);
    let field = *pos;
    let delimiter = loop {
        let index = *pos;
        match bump(text, pos) {
            Some('{') => return Err("unexpected '{' in field name"),
            Some('[') => {
                // Delimiters inside a bracketed item do not close the field.
                *pos = text[*pos..]
                    .find(']')
                    .map_or(text.len(), |end| *pos + end + 1);
            }
            Some(c @ ('!' | ':' | '}')) => {
                row.field = Some(field..index);
                row.spec = Some(index..index);
                break c;
            }
            None => return Err("expected '}' before end of string"),
            _ => {}
        }
    };
    if delimiter == '}' {
        return Ok(Some(row));
    }
    if delimiter == '!' {
        let start = *pos;
        let conversion =
            bump(text, pos).ok_or("end of string while looking for conversion specifier")?;
        if conversion != '\0' {
            row.conversion = Some(start..*pos);
        }
        match bump(text, pos) {
            Some('}') => return Ok(Some(row)),
            Some(':') | None => {}
            _ => return Err("expected ':' after conversion specifier"),
        }
    }
    let spec = *pos;
    let mut depth = 1usize;
    while let Some(offset) = text[*pos..].find(['{', '}']) {
        let index = *pos + offset;
        *pos = index + 1;
        if text.as_bytes()[index] == b'{' {
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                row.spec = Some(spec..index);
                return Ok(Some(row));
            }
        }
    }
    *pos = text.len();
    Err("unmatched '{' in format spec")
}
