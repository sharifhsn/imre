//! Validate a record while comparing one top-level field. Only publish a
//! predicate after consuming the entire document. On decline the native
//! decoder retains responsibility for diagnostics and document ownership.

use super::syntax::Cursor;

/// One bit per quote, backslash or forbidden control byte. UTF-8 is
/// guaranteed by the input type, including in fields we do not compare.
#[cfg(target_arch = "x86_64")]
#[inline]
fn mask(block: &[u8; 16]) -> u16 {
    use std::arch::x86_64::*;
    // SAFETY: x86-64 includes SSE2. All 16 bytes belong to the borrowed block.
    unsafe {
        let v = _mm_loadu_si128(block.as_ptr().cast());
        let quote = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'"' as i8));
        let escape = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'\\' as i8));
        let control = _mm_cmpeq_epi8(_mm_and_si128(v, _mm_set1_epi8(-32)), _mm_setzero_si128());
        _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(quote, escape), control)) as u16
    }
}

#[derive(Default)]
pub(super) struct Markers {
    #[cfg(target_arch = "x86_64")]
    base: usize,
    pending: u64,
}

impl Markers {
    /// Find the next quote, backslash or control. To reuse the bitmap the
    /// caller must have skipped at least one marker since the previous scan:
    /// an opening quote or an escaped quote/backslash. Drop that bit and
    /// restart if additional markers (e.g. tabs) still precede the cursor.
    #[inline]
    pub(super) fn scan(&mut self, c: &mut Cursor<'_>) -> Option<()> {
        let bytes = c.source.as_bytes();
        #[cfg(target_arch = "x86_64")]
        {
            let rest = self.pending & self.pending.wrapping_sub(1);
            if rest != 0 {
                let pos = self.base + rest.trailing_zeros() as usize;
                if pos >= c.pos {
                    self.pending = rest & (rest - 1);
                    c.pos = pos;
                    return Some(());
                }
            }
            self.pending = 0;
            while let Some(block) = bytes[c.pos..].first_chunk::<64>() {
                let mut bits = 0;
                for (i, part) in block.as_chunks::<16>().0.iter().enumerate() {
                    bits |= u64::from(mask(part)) << (16 * i);
                }
                if bits != 0 {
                    self.base = c.pos;
                    self.pending = bits & (bits - 1);
                    c.pos += bits.trailing_zeros() as usize;
                    return Some(());
                }
                c.pos += 64;
            }
            while let Some(block) = bytes[c.pos..].first_chunk::<16>() {
                let bits = mask(block);
                if bits != 0 {
                    c.pos += bits.trailing_zeros() as usize;
                    return Some(());
                }
                c.pos += 16;
            }
        }
        c.pos += bytes[c.pos..]
            .iter()
            .position(|b| matches!(b, b'"' | b'\\' | 0..=31))?;
        Some(())
    }

    #[inline]
    fn string<'a>(&mut self, c: &mut Cursor<'a>, plain: bool) -> Option<&'a [u8]> {
        let bytes = c.source.as_bytes();
        let start = c.pos;
        loop {
            self.scan(c)?;
            match c.peek()? {
                b'"' => {
                    c.pos += 1;
                    return bytes.get(start..c.pos - 1);
                }
                // Only skip escapes that do not require Unicode validation
                // and cannot affect a comparison or shadow the selected key.
                b'\\'
                    if !plain
                        && matches!(
                            bytes.get(c.pos + 1)?,
                            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
                        ) =>
                {
                    c.pos += 2;
                    self.pending = 0;
                }
                _ => return None,
            }
        }
    }
}

#[inline]
fn token(c: &mut Cursor<'_>) -> Option<u8> {
    let mut b = c.peek()?;
    if b <= b' ' {
        std::hint::cold_path();
        c.space();
        b = c.peek()?;
    }
    c.pos += 1;
    Some(b)
}

#[inline]
fn take(c: &mut Cursor<'_>, expected: u8) -> Option<()> {
    (token(c)? == expected).then_some(())
}

pub(crate) fn try_match(text: &str, key: &str, literal: &str) -> Option<bool> {
    let mut c = Cursor {
        source: text,
        pos: 0,
    };
    let mut markers = Markers::default();
    take(&mut c, b'{')?;
    // Sentinel followed by one bit per open container (object=1, array=0).
    // Deeper documents and missing fields always go to the regular decoder.
    const ROOT: u64 = 0b11;
    let mut stack = ROOT;
    let mut result = None;
    loop {
        let mut selected = false;
        if stack & 1 != 0 {
            take(&mut c, b'"')?;
            let name = markers.string(&mut c, true)?;
            selected = stack == ROOT && name == key.as_bytes();
            if selected {
                // Last value wins, even when it is no longer a string.
                result = Some(false);
            }
            take(&mut c, b':')?;
        }
        match token(&mut c)? {
            b'"' => {
                let value = markers.string(&mut c, selected)?;
                if selected {
                    result = Some(value == literal.as_bytes());
                }
            }
            open @ (b'{' | b'[') => {
                let object = open == b'{';
                let close = if object { b'}' } else { b']' };
                if c.peek().is_some_and(|b| b <= b' ') {
                    std::hint::cold_path();
                    c.space();
                }
                if c.peek() == Some(close) {
                    c.pos += 1;
                } else {
                    stack = stack.checked_mul(2)? | u64::from(object);
                    continue;
                }
            }
            _ => {
                // Reuse the general scalar grammar. Longer tokens must be
                // checked against Python's configured decimal digit limit.
                c.pos -= 1;
                if c.scalar().ok()?.len() > 640 {
                    return None;
                }
            }
        }
        loop {
            let delimiter = token(&mut c)?;
            if delimiter == b',' {
                break;
            }
            let close = if stack & 1 != 0 { b'}' } else { b']' };
            if delimiter != close {
                return None;
            }
            stack >>= 1;
            if stack == 1 {
                c.space();
                return if c.pos == text.len() { result } else { None };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::try_match;

    #[test]
    fn selects_only_the_last_top_level_value() {
        for (s, expected) in [
            (r#"{"other":[{"x":"λ"}],"x":"λ"}"#, true),
            (r#"{"x":"λ","other":{"x":"wrong"},"x":null}"#, false),
            (
                r#"{"x":false,"x":"λ","extra":[-0,1.5e-3,true, {}, [ ]]}"#,
                true,
            ),
            (r#"{"x":"λ","x":{"x":"λ"}}"#, false),
        ] {
            assert_eq!(try_match(s, "x", "λ"), Some(expected), "{s}");
        }
        assert_eq!(try_match(r#"{"é":""}"#, "é", ""), Some(true));
    }

    #[test]
    fn declines_instead_of_masking_errors_or_escaping() {
        for s in [
            r#"[{"x":"y"}]"#,
            r#"{"other":{"x":"y"}}"#,
            r#"{"x":"y","\u0078":null}"#,
            r#"{"x":"\u0079"}"#,
            r#"{"x":"y","extra":"\ud800"}"#,
            r#"{"x":"y","extra":"\q"}"#,
            r#"{"x":"y","extra":[01]}"#,
            r#"{"x":"y","extra":[1e]}"#,
            r#"{"x":"y","extra":[null,]}"#,
            r#"{"x":"y",}"#,
            r#"{"x":"y"}[]"#,
            "{\"x\":\"y\"}\u{000c}",
        ] {
            assert_eq!(try_match(s, "x", "y"), None, "{s}");
        }
        let long = format!(r#"{{"x":"y","n":{}}}"#, "1".repeat(641));
        assert_eq!(try_match(&long, "x", "y"), None);
        let deep = format!(r#"{{"x":"y","a":{}0{}}}"#, "[".repeat(63), "]".repeat(63));
        assert_eq!(try_match(&deep, "x", "y"), None);
    }

    #[test]
    fn validates_both_sides_of_block_boundaries() {
        // Move quotes, escapes, inter-token whitespace and an invalid control
        // through every lane of both full blocks and shorter tails.
        for n in 0..130 {
            let text = format!(
                "{{\"p\":\"{}\\\"β\\\\\",\t\r\"x\"\n:\t\"y\",\"extra\":\"{}β\"}}\r\n",
                "p".repeat(n),
                "a".repeat(129 - n)
            );
            assert_eq!(try_match(&text, "x", "y"), Some(true));
            assert_eq!(
                try_match(&text.replacen('β', "\u{001f}", 1), "x", "y"),
                None
            );
            let cut = text.rfind('β').unwrap();
            assert_eq!(try_match(&text[..cut], "x", "y"), None);
        }
    }
}
