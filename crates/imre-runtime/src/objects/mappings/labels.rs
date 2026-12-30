//! String keys with a common prefix and a decimal ordinal.
//!
//! Validate every spelling at insertion. A matching lookup then needs
//! only the live entry, without following its key into a second allocation.
//! Keep the ordinary hash index for mutations and irregular input.

use super::{Locator, ScalarKey};

const PREFIX_BYTES: usize = 8;
const MAX_DIGITS: usize = 9;

pub(super) struct Numbered {
    prefix: [u8; PREFIX_BYTES],
    used: u8,
    width: u8,
    first: u32,
    count: u32,
    scattered: Option<Box<Positions>>,
}

// Keep the secondary index out of line. A contiguous sequence needs no
// extra allocation, even when the first ordinal is large.
struct Positions {
    slots: Vec<u32>,
}

impl Numbered {
    fn first(text: &str) -> Option<Self> {
        let key = text.as_bytes();
        if key.len() > PREFIX_BYTES + MAX_DIGITS {
            return None;
        }
        let digits = key.iter().rev().take_while(|c| c.is_ascii_digit()).count();
        let used = key.len() - digits;
        if used > PREFIX_BYTES || digits == 0 || digits > MAX_DIGITS {
            return None;
        }
        let mut prefix = [0; PREFIX_BYTES];
        prefix[..used].copy_from_slice(&key[..used]);
        let first = key[used..]
            .iter()
            .fold(0u32, |n, &c| n * 10 + u32::from(c - b'0'));
        Some(Self {
            prefix,
            used: used as u8,
            width: if key[used] == b'0' { digits as u8 } else { 1 },
            first,
            count: 1,
            scattered: None,
        })
    }

    pub(super) fn covers(&self, length: usize) -> bool {
        self.count as usize == length
    }

    #[inline]
    fn ordinal(&self, text: &str) -> Option<u32> {
        let (prefix, digits) = text.as_bytes().split_at_checked(self.used as usize)?;
        let width = self.width as usize;
        if digits.len() < width
            || digits.len() > MAX_DIGITS
            || (digits.len() > width && digits[0] == b'0')
            || prefix != &self.prefix[..self.used as usize]
        {
            return None;
        }
        let mut n = 0;
        for &c in digits {
            let digit = c.wrapping_sub(b'0');
            if digit > 9 {
                return None;
            }
            n = n * 10 + u32::from(digit);
        }
        Some(n)
    }

    #[inline]
    pub(super) fn position(&self, text: &str) -> Option<usize> {
        let n = self.ordinal(text)?;
        match &self.scattered {
            None => Some(n.checked_sub(self.first)? as usize),
            Some(index) => {
                let i = *index.slots.get(n as usize)?;
                (i != u32::MAX).then_some(i as usize)
            }
        }
    }

    fn append(&mut self, text: &str) -> Option<()> {
        let n = self.ordinal(text)?;
        let end = self.count.checked_add(1)?;
        if self.scattered.is_none() && self.first + self.count == n {
            self.count = end;
            return Some(());
        }

        // Never let a sparse name force a large reservation. Build the
        // ordinal-to-position map only on the first gap. A deleted position
        // stays vacant in the entries until reinsertion updates this slot.
        let limit = end.saturating_mul(4).saturating_add(16);
        if n >= limit {
            return None;
        }
        if self.scattered.is_none() {
            let past = self.first + self.count;
            if past > limit {
                return None;
            }
            let mut slots = Vec::new();
            slots.try_reserve(past.max(n + 1) as usize).ok()?;
            slots.resize(self.first as usize, u32::MAX);
            slots.extend(0..self.count);
            self.scattered = Some(crate::fallible_box::try_box(Positions { slots }).ok()?);
        }
        let slots = &mut self.scattered.as_mut()?.slots;
        let required = n as usize + 1;
        if required > slots.len() {
            slots.try_reserve(required - slots.len()).ok()?;
            slots.resize(required, u32::MAX);
        }
        slots[n as usize] = self.count;
        self.count = end;
        Some(())
    }
}

impl Locator {
    /// No owners or values are cached. Overwriting a value and leaving a
    /// hole on deletion both preserve the proof for every live position.
    #[inline]
    pub(super) fn observe_label<K: ScalarKey>(&mut self, key: &K, position: usize) {
        let Some(text) = key.label() else { return };
        if position == 0 {
            *self = Numbered::first(text).map_or(Self::Disabled, Self::Numbered);
        } else if let Self::Numbered(labels) = self
            && (!labels.covers(position) || labels.append(text).is_none())
        {
            *self = Self::Disabled;
        }
    }

    #[inline]
    pub(super) fn forget_labels(&mut self) {
        if matches!(self, Self::Numbered(_)) {
            *self = Self::Disabled;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Str, StrOwner, Table, Tables};
    use super::*;

    fn key(s: &str) -> StrOwner {
        StrOwner::new(Str::new(s))
    }

    fn get(tables: &Tables<usize>, s: &str) -> Option<usize> {
        let name = key(s);
        // SAFETY: name is a rooted string for this string-keyed table.
        unsafe { tables.try_lookup(name.word()) }.ok().unwrap()
    }

    #[test]
    fn validate_every_byte_before_returning_a_position() {
        let labels = Numbered::first("μ\0/00").unwrap();
        for (key, expected) in [
            ("μ\0/00", Some(0)),
            ("μ\0/01", Some(1)),
            ("μ\0/99", Some(99)),
            ("μ\0/101", Some(101)),
            ("μ\0/1", None),
            ("μ\0/001", None),
            ("μ\0/0a", None),
            ("μ\0/0１", None),
            ("μ\0/000", None),
            ("μ\0/1234567890", None),
            ("x", None),
            ("μ\0x10", None),
        ] {
            assert_eq!(labels.position(key), expected, "{key}");
        }
        assert!(Numbered::first("0000000000").is_none());
        assert!(Numbered::first("too-long-string-0").is_none());
        assert!(Numbered::first("n").is_none());
    }

    #[test]
    fn dense_labels_can_start_anywhere_and_arrive_out_of_order() {
        let mut table = Table::<StrOwner, usize>::new();
        for i in 0..240 {
            let n = i * 3 / 2 + 1;
            table.insert(key(&format!("r{n:03}")), n + 90).ok().unwrap();
        }
        table.remove(&key("r002")).unwrap();
        let mut tables = Tables::Str(table);
        for n in 0..365 {
            let expected = (n < 360 && n % 3 != 0 && n != 2).then_some(n + 90);
            assert_eq!(get(&tables, &format!("r{n:03}")), expected);
        }
        assert_eq!(get(&tables, "r0004"), None);
        assert_eq!(get(&tables, "r4"), None);
        let Tables::Str(t) = &mut tables else {
            unreachable!()
        };
        for n in (0..360).step_by(3).rev() {
            t.store_hashed(&key(&format!("r{n:03}")), n + 3, |slot, value| {
                *slot = value
            })
            .ok()
            .unwrap();
        }
        t.insert(key("r002"), 77).ok().unwrap();
        assert!(matches!(t.prefix.locator, Locator::Numbered(_)));
        let k = key("r007");
        // SAFETY: k roots the exact string key during both calls.
        unsafe {
            assert_eq!(
                t.store_borrowed::<false>(k.word(), 33).ok(),
                Some((97, false))
            );
            assert_eq!(
                t.store_borrowed::<true>(k.word(), 33).ok(),
                Some((97, false))
            );
        }
        assert_eq!(get(&tables, "r002"), Some(77));
        assert_eq!(get(&tables, "r007"), Some(33));
        assert_eq!(get(&tables, "r357"), Some(360));
        let Tables::Str(t) = &mut tables else {
            unreachable!()
        };
        t.insert(key("r999999999"), 15).ok().unwrap();
        assert!(!matches!(t.prefix.locator, Locator::Numbered(_)));
        assert_eq!(get(&tables, "r999999999"), Some(15));
        assert_eq!(get(&tables, "r007"), Some(33));
    }

    #[test]
    fn large_contiguous_offsets_need_no_slots() {
        let mut labels = Numbered::first("id999999997").unwrap();
        labels.append("id999999998").unwrap();
        labels.append("id999999999").unwrap();
        assert!(labels.scattered.is_none());
        assert_eq!(labels.position("id999999999"), Some(2));
        assert_eq!(labels.position("id999999996"), None);
        assert_eq!(labels.append("id0"), None);
    }

    #[test]
    fn numbered_reads_survive_mutations_and_revert_on_reordering() {
        let mut table = Table::<StrOwner, usize>::new();
        for i in 0..160 {
            let k = key(&format!("v{i:02}"));
            if i % 2 == 0 {
                table.insert(k, i + 7).ok().unwrap();
            } else {
                table
                    .store_hashed(&k, i + 7, |slot, value| *slot = value)
                    .ok()
                    .unwrap();
            }
        }
        assert!(matches!(table.prefix.locator, Locator::Numbered(_)));
        table.insert(key("v02"), 888).ok().unwrap();
        table.remove(&key("v01")).unwrap();
        let mut tables = Tables::Str(table);
        assert_eq!(get(&tables, "v01"), None);
        assert_eq!(get(&tables, "v1"), None);
        assert_eq!(get(&tables, "v02"), Some(888));
        assert_eq!(get(&tables, "v102"), Some(109));
        assert_eq!(get(&tables, "v0102"), None);
        let Tables::Str(t) = &mut tables else {
            unreachable!()
        };
        for i in 3..100 {
            t.remove(&key(&format!("v{i:02}"))).unwrap();
        }
        assert!(!matches!(t.prefix.locator, Locator::Numbered(_)));
        t.insert(key("v01"), 33).ok().unwrap();
        assert_eq!(get(&tables, "v01"), Some(33));
        assert_eq!(get(&tables, "v102"), Some(109));
    }

    #[test]
    fn shortened_or_irregular_sequences_cannot_reuse_the_old_positions() {
        for pop in [true, false] {
            let mut table = Table::<StrOwner, usize>::new();
            table.insert(key("s0"), 4).ok().unwrap();
            table.insert(key("s1"), 5).ok().unwrap();
            if pop {
                drop(table.pop_last());
            }
            table.insert(key("other"), 6).ok().unwrap();
            assert!(!matches!(table.prefix.locator, Locator::Numbered(_)));
            let tables = Tables::Str(table);
            assert_eq!(get(&tables, "s1"), (!pop).then_some(5));
            assert_eq!(get(&tables, "s2"), None);
            assert_eq!(get(&tables, "other"), Some(6));
        }
    }
}
