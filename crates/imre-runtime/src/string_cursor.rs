//! Translate Python character indices to UTF-8 offsets on each long string.

use crate::{StrOwner, string_cache::indexed};

pub(crate) const MIN_BYTES: usize = 256;
// One machine word per block, allocated only for nonlocal access.
pub(crate) const BLOCK: usize = 64;

#[derive(Clone, Copy, Default)]
struct Position {
    scalar: usize,
    byte: usize,
}

#[derive(Default)]
pub(crate) struct Cursor {
    // Furthest known boundary. All offsets survive an append, even if it moves
    // the buffer. Arbitrary mutation discards the entire index.
    counted: Position,
    recent: Position,
    // Byte offsets of characters BLOCK, 2 * BLOCK, ... (zero is implicit).
    blocks: Vec<usize>,
    #[cfg(test)]
    walked: usize,
}

impl Cursor {
    fn length(&mut self, text: &str) -> usize {
        if self.counted.byte != text.len() {
            let extra = text[self.counted.byte..].chars().count();
            self.counted.scalar += extra;
            self.counted.byte = text.len();
            #[cfg(test)]
            {
                self.walked += extra;
            }
        }
        self.counted.scalar
    }

    fn remember(&mut self, position: Position) {
        self.recent = position;
        if position.byte > self.counted.byte {
            self.counted = position;
        }
    }

    /// Extend the sparse index only through the requested block. Each complete
    /// block is traversed at most once, even as the string grows.
    fn checkpoint(&mut self, text: &str, target: usize) -> Position {
        let block = target / BLOCK;
        while self.blocks.len() < block {
            let start = self.blocks.last().copied().unwrap_or(0);
            let mut chars = text[start..].chars();
            chars.nth(BLOCK - 1).expect("within the counted prefix");
            self.blocks.push(text.len() - chars.as_str().len());
            #[cfg(test)]
            {
                self.walked += BLOCK;
            }
        }
        Position {
            scalar: block * BLOCK,
            byte: if block == 0 {
                0
            } else {
                self.blocks[block - 1]
            },
        }
    }

    /// An unknown suffix is walked once. Within the counted prefix, walk at
    /// most BLOCK characters from a nearby boundary or a sparse checkpoint.
    fn seek(&mut self, text: &str, target: usize) -> Option<usize> {
        let end = self.counted;
        let from = if target > end.scalar {
            if target - end.scalar > text.len() - end.byte {
                return None;
            }
            // A distant ASCII boundary can be reached a word at a time.
            // Only inspect the unknown suffix, never rescan a known prefix.
            let distance = target - end.scalar;
            if distance >= BLOCK && text.as_bytes()[end.byte..end.byte + distance].is_ascii() {
                let byte = end.byte + distance;
                self.remember(Position {
                    scalar: target,
                    byte,
                });
                #[cfg(test)]
                {
                    self.walked += distance;
                }
                return Some(byte);
            }
            end
        } else if end.scalar == end.byte {
            // Every character in this prefix occupies one byte.
            return Some(target);
        } else if self.recent.scalar.abs_diff(target) <= BLOCK {
            self.recent
        } else if end.scalar - target <= BLOCK {
            end
        } else if text.len() < MIN_BYTES {
            Position::default()
        } else {
            self.checkpoint(text, target)
        };
        #[cfg(test)]
        {
            self.walked += from.scalar.abs_diff(target);
        }
        let byte = match target.cmp(&from.scalar) {
            std::cmp::Ordering::Equal => from.byte,
            std::cmp::Ordering::Less => {
                text[..from.byte]
                    .char_indices()
                    .rev()
                    .nth(from.scalar - target - 1)?
                    .0
            }
            std::cmp::Ordering::Greater => {
                let mut chars = text[from.byte..].chars();
                if chars.nth(target - from.scalar - 1).is_none() {
                    // Record the true length so repeated misses cost O(1).
                    self.length(text);
                    return None;
                }
                text.len() - chars.as_str().len()
            }
        };
        self.remember(Position {
            scalar: target,
            byte,
        });
        Some(byte)
    }

    /// Map a nonnegative, possibly out-of-range character index to a byte boundary.
    pub(crate) fn boundary(&mut self, text: &str, index: usize) -> usize {
        if index >= text.len() {
            text.len()
        } else if index == 0 {
            0
        } else {
            self.seek(text, index).unwrap_or(text.len())
        }
    }
}

/// Use a temporary cursor for short strings so they never acquire cache entries.
pub(crate) fn with_cursor<R>(text: &StrOwner, f: impl FnOnce(&mut Cursor) -> R) -> R {
    if text.len() < MIN_BYTES {
        f(&mut Cursor::default())
    } else {
        indexed(text, f)
    }
}

fn offset(bound: isize, len: usize) -> usize {
    if bound < 0 {
        len.saturating_sub(bound.unsigned_abs())
    } else {
        (bound as usize).min(len)
    }
}

/// Resolve a bound close to either end without counting the string.
fn edge_boundary(text: &str, bound: isize) -> Option<usize> {
    let bytes = text.len() as isize;
    if bound >= bytes {
        Some(text.len())
    } else if bound == 0 || bound <= -bytes {
        Some(0)
    } else if bound.unsigned_abs() >= 8 {
        None
    } else if bound < 0 {
        Some(
            text.char_indices()
                .rev()
                .nth(bound.unsigned_abs() - 1)
                .map_or(0, |(i, _)| i),
        )
    } else {
        Some(
            text.char_indices()
                .nth(bound as usize)
                .map_or(text.len(), |(i, _)| i),
        )
    }
}

/// Positive bounds only need the prefix up to the requested boundary. Distant
/// negative bounds on long strings share the cached character count with len.
pub(crate) fn region(text: &StrOwner, first: isize, last: isize) -> &str {
    let source = text.as_str();
    let bytes = source.len();
    if first == 0 && last >= bytes as isize {
        return source;
    }
    // The prefix can be ASCII even when the rest of the string is not. Bound
    // the scan so increasing slice offsets never rescan a long prefix.
    let ascii_prefix = |stop| {
        if text.known_ascii() {
            return true;
        }
        if stop >= MIN_BYTES || !source.as_bytes()[..stop].is_ascii() {
            return false;
        }
        // Remember a full scan, but avoid a write for very small strings.
        if stop == bytes && bytes > 16 {
            text.mark_ascii();
        }
        true
    };
    if first >= 0 && last >= 0 {
        let start = first as usize;
        let stop = (last as usize).min(bytes);
        if start >= stop {
            return "";
        }
        if ascii_prefix(stop) {
            return &source[start..stop];
        }
    } else if ascii_prefix(bytes) {
        return source
            .get(offset(first, bytes)..offset(last, bytes))
            .unwrap_or("");
    } else if let Some(start) = edge_boundary(source, first)
        && let Some(stop) = edge_boundary(source, last)
    {
        return source.get(start..stop).unwrap_or("");
    }
    cursor_region(text, first, last)
}

// Keep the cursor and its stack space off the ASCII path.
#[inline(never)]
fn cursor_region(text: &StrOwner, first: isize, last: isize) -> &str {
    // For positive bounds the second seek can continue from the first, even
    // with a temporary cursor on a short Unicode string.
    with_cursor(text, |cursor| {
        let limit = if first < 0 || last < 0 {
            cursor.length(text)
        } else {
            text.len()
        };
        let start = offset(first, limit);
        let stop = offset(last, limit);
        if start >= stop {
            return "";
        }
        let a = cursor.boundary(text, start);
        let b = cursor.boundary(text, stop);
        &text[a..b]
    })
}

#[inline]
pub(crate) fn length(text: &StrOwner) -> usize {
    if text.known_ascii() {
        return text.len();
    }
    let count = if text.len() < MIN_BYTES {
        text.chars().count()
    } else {
        indexed(text, |cursor| cursor.length(text))
    };
    if count == text.len() && count >= 8 {
        text.mark_ascii();
    }
    count
}

pub(crate) fn character(text: &StrOwner, index: isize) -> Option<char> {
    if text.known_ascii() {
        let at = if index < 0 {
            text.len().checked_add_signed(index)?
        } else {
            index as usize
        };
        return text.as_bytes().get(at).copied().map(char::from);
    }
    // Keep endpoint reads cheap even for a cold, very large string.
    if text.len() < MIN_BYTES || index.unsigned_abs() < 8 {
        return if index < 0 {
            text.chars().rev().nth(index.unsigned_abs() - 1)
        } else {
            text.chars().nth(index as usize)
        };
    }
    indexed(text, |cursor| {
        let target = if index < 0 {
            cursor.length(text).checked_sub(index.unsigned_abs())?
        } else {
            index as usize
        };
        text[cursor.seek(text, target)?..].chars().next()
    })
}

/// A one-byte UTF-8 needle is ASCII and can only match at a scalar boundary.
fn find_byte_offset(text: &str, needle: &str) -> Option<usize> {
    match needle.as_bytes() {
        [ascii] => memchr::memchr(*ascii, text.as_bytes()),
        _ => text.find(needle),
    }
}

pub(crate) fn find(text: &StrOwner, needle: &str, start: usize) -> Option<usize> {
    if text.known_ascii() || (start != 0 && text.len() < MIN_BYTES && text.is_ascii()) {
        return find_byte_offset(text.get(start..)?, needle).map(|offset| start + offset);
    }
    if start == 0 {
        // An unbounded search need not allocate cursor metadata.
        let offset = find_byte_offset(text, needle)?;
        return Some(text[..offset].chars().count());
    }
    with_cursor(text, |cursor| {
        let byte = cursor.seek(text, start)?;
        let remainder = &text[byte..];
        let offset = find_byte_offset(remainder, needle)?;
        let scalar = if cursor.counted.scalar == text.len() {
            byte + offset
        } else {
            start + remainder[..offset].chars().count()
        };
        cursor.remember(Position {
            scalar,
            byte: byte + offset,
        });
        Some(scalar)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Str;

    #[test]
    fn interleaved_scans_walk_linear_prefixes_without_checkpoints() {
        for n in [1024, 4096, 16_384] {
            let a = StrOwner::new(Str::from("xé".repeat(n)));
            let b = StrOwner::new(Str::from("🦊e".repeat(n)));
            for i in 0..2 * n {
                assert_eq!(length(&a), 2 * n);
                assert_eq!(character(&a, i as isize), Some(['x', 'é'][i % 2]));
                assert_eq!(character(&b, -1 - i as isize), Some(['e', '🦊'][i % 2]));
            }
            for text in [&a, &b] {
                indexed(text, |cursor| {
                    assert!(cursor.blocks.is_empty());
                    // One length pass and one traversal, regardless of n.
                    assert!((2 * n + 1..=4 * n).contains(&cursor.walked));
                });
            }
        }
    }

    #[test]
    fn partitioning_long_strings_has_linear_traversal_cost() {
        for n in [256, 1024, 4096] {
            for part in ["abcdefgh", "aé界🦊e\u{301}fg"] {
                let text = StrOwner::new(Str::from(part.repeat(n)));
                for i in 0..n {
                    let start = (i * 8) as isize;
                    assert_eq!(region(&text, start, start + 8), part);
                }
                indexed(&text, |cursor| {
                    assert!(cursor.walked > 0 && cursor.walked <= n * 8);
                    assert!(cursor.blocks.is_empty());
                });
            }
        }
    }

    #[test]
    fn slicing_near_the_edges_leaves_the_rest_uncounted() {
        let text = StrOwner::new(Str::from("é".repeat(4096)));
        assert_eq!(region(&text, -2, isize::MAX), "éé");
        assert_eq!(region(&text, 3, 6), "ééé");
        assert_eq!(indexed(&text, |cursor| cursor.counted.scalar), 6);
    }

    #[test]
    fn nonlocal_access_has_bounded_work_per_read() {
        for n in [1024, 4096, 16_384] {
            let text = StrOwner::new(Str::from("aé界🦊".repeat(n / 4)));
            for i in 0..n {
                let at = (i * 457) % n;
                assert_eq!(
                    character(&text, at as isize),
                    Some(['a', 'é', '界', '🦊'][at % 4])
                );
            }
            indexed(&text, |cursor| {
                // At most two passes to count and index, then at most one block per read.
                assert!(cursor.walked <= n * (2 + BLOCK));
                assert!(!cursor.blocks.is_empty());
                assert!(cursor.blocks.len() <= n / BLOCK);
            });
        }
    }

    #[test]
    fn appends_count_only_the_suffix_and_other_edits_discard_offsets() {
        let mut text = StrOwner::new(Str::from("x".repeat(MIN_BYTES)));
        assert_eq!(length(&text), MIN_BYTES);
        assert!(text.known_ascii());
        for i in 1..=2048 {
            StrOwner::get_mut_for_append(&mut text).unwrap().push('é');
            assert!(!text.known_ascii());
            assert_eq!(length(&text), MIN_BYTES + i);
        }
        assert_eq!(indexed(&text, |cursor| cursor.walked), MIN_BYTES + 2048);
        assert_eq!(character(&text, 1000), Some('é'));
        assert_eq!(character(&text, isize::MIN), None);
        assert_eq!(character(&text, isize::MAX), None);
        let bytes = text.len();
        *StrOwner::get_mut(&mut text).unwrap() = Str::from("a".repeat(bytes));
        assert_eq!(character(&text, 1000), Some('a'));
        assert_eq!(length(&text), bytes);
        assert!(indexed(&text, |cursor| cursor.blocks.is_empty()));
    }

    #[test]
    fn searches_and_indices_can_move_in_either_direction() {
        for unit in ["abc", "aé🦀", "e\u{301}\0"] {
            let text = StrOwner::new(Str::from(unit.repeat(400)));
            let chars: Vec<_> = text.chars().collect();
            for at in [1, 503, 87, 1199, 600, 1200, 1201, 0] {
                for needle in ["", "a", "é", "🦀", "absent"] {
                    let rest: String = chars.iter().skip(at).collect();
                    let expected = (at <= chars.len())
                        .then(|| rest.find(needle))
                        .flatten()
                        .map(|byte| at + rest[..byte].chars().count());
                    assert_eq!(find(&text, needle, at), expected);
                }
                assert_eq!(length(&text), chars.len());
                assert_eq!(character(&text, at as isize), chars.get(at).copied());
                assert_eq!(
                    character(&text, -(at as isize) - 1),
                    chars.iter().rev().nth(at).copied()
                );
            }
            let observer = StrOwner::downgrade(&text);
            drop(text);
            assert!(observer.upgrade().is_none());
        }
    }
}
