//! Native string.Formatter grammar. Delimiters are ASCII.
use crate::markup::bump;
pub use crate::markup::{Markup, markup};
use std::ops::Range;

pub type Result<T> = std::result::Result<T, &'static str>;

/// Read Unicode decimal digits up to the next token, checking the signed field-size limit.
pub fn decimal(tail: &mut &str) -> Result<Option<usize>> {
    let mut value = 0isize;
    let mut end = 0;
    for (i, c) in tail.char_indices() {
        let Some(digit) = crate::numbers::decimal_digit(c) else {
            break;
        };
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(isize::from(digit)))
            .ok_or("Too many decimal digits in format string")?;
        end = i + c.len_utf8();
    }
    *tail = &tail[end..];
    Ok((end != 0).then_some(value as usize))
}

pub enum Key {
    Integer(usize),
    Text(Range<usize>),
}

fn key(text: &str, span: Range<usize>) -> Result<Key> {
    let mut tail = &text[span.clone()];
    if let Some(value) = decimal(&mut tail)?
        && tail.is_empty()
    {
        return Ok(Key::Integer(value));
    }
    Ok(Key::Text(span))
}

pub fn first(text: &str) -> Result<(Key, usize)> {
    let end = text.find(['.', '[']).unwrap_or(text.len());
    Ok((key(text, 0..end)?, end))
}

/// On a malformed segment the cursor stays at the position reached by that failure.
pub fn field(text: &str, pos: &mut usize) -> Result<Option<(bool, Key)>> {
    let Some(c) = bump(text, pos) else {
        return Ok(None);
    };
    let start = *pos;
    let (end, attribute) = match c {
        '.' => {
            *pos += text[start..].find(['.', '[']).unwrap_or(text.len() - start);
            (*pos, true)
        }
        '[' => {
            let Some(offset) = text[start..].find(']') else {
                *pos = text.len();
                return Err("Missing ']' in format string");
            };
            *pos = start + offset + 1;
            (start + offset, false)
        }
        _ => return Err("Only '.' or '[' may follow ']' in format field specifier"),
    };
    if start == end {
        return Err("Empty attribute in format string");
    }
    let item = if attribute {
        Key::Text(start..end)
    } else {
        key(text, start..end)?
    };
    Ok(Some((attribute, item)))
}
