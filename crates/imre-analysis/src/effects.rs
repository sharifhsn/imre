//! One ordered universe of observations per solve. Share it across all
//! functions and materialize only nonempty groups of 64 bits per component.
//! Unions work on words. Diagnostics iterate in semantic order without
//! exposing the solve-local numbering or hash-table iteration order.
use crate::Observation;
use std::{collections::BTreeSet, fmt, sync::Arc};

#[derive(Debug, Clone, Copy)]
struct Chunk {
    index: usize,
    bits: u64,
}

#[derive(Clone, Default)]
pub struct Effects {
    domain: Arc<[Observation]>,
    chunks: Arc<[Chunk]>,
}

impl Effects {
    pub fn contains(&self, e: &Observation) -> bool {
        let Ok(index) = self.domain.binary_search(e) else {
            return false;
        };
        let Ok(chunk) = self.chunks.binary_search_by_key(&(index / 64), |c| c.index) else {
            return false;
        };
        self.chunks[chunk].bits & (1 << (index % 64)) != 0
    }
    pub(crate) fn remove(&mut self, effect: Observation) {
        let Ok(index) = self.domain.binary_search(&effect) else {
            return;
        };
        let Ok(chunk) = self.chunks.binary_search_by_key(&(index / 64), |c| c.index) else {
            return;
        };
        let bit = 1 << (index % 64);
        if self.chunks[chunk].bits & bit == 0 {
            return;
        }
        if self.chunks[chunk].bits == bit {
            let mut chunks = self.chunks.to_vec();
            chunks.remove(chunk);
            self.chunks = chunks.into();
        } else {
            Arc::make_mut(&mut self.chunks)[chunk].bits &= !bit;
        }
    }
    pub fn iter(&self) -> EffectIter<'_> {
        EffectIter {
            domain: &self.domain,
            chunks: self.chunks.iter(),
            base: 0,
            bits: 0,
        }
    }
}

impl PartialEq for Effects {
    fn eq(&self, other: &Self) -> bool {
        // Identical sets can come from two different solves and domains.
        self.iter().eq(other.iter())
    }
}
impl Eq for Effects {}

impl fmt::Debug for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

pub struct EffectIter<'a> {
    domain: &'a [Observation],
    chunks: std::slice::Iter<'a, Chunk>,
    base: usize,
    bits: u64,
}
impl<'a> Iterator for EffectIter<'a> {
    type Item = &'a Observation;
    fn next(&mut self) -> Option<Self::Item> {
        if self.bits == 0 {
            let chunk = self.chunks.next()?;
            self.base = chunk.index * 64;
            self.bits = chunk.bits;
        }
        let index = self.base + self.bits.trailing_zeros() as usize;
        self.bits &= self.bits - 1;
        Some(&self.domain[index])
    }
}
impl<'a> IntoIterator for &'a Effects {
    type Item = &'a Observation;
    type IntoIter = EffectIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A single dense workspace reused by every component. Clear only words
/// touched by this row. Every child consumed here is from the same solve.
pub(crate) struct Union {
    domain: Arc<[Observation]>,
    words: Vec<u64>,
    touched: Vec<usize>,
}

impl Union {
    pub(crate) fn new(direct: &[BTreeSet<Observation>]) -> Self {
        let mut domain: Vec<_> = direct.iter().flatten().copied().collect();
        domain.sort_unstable();
        domain.dedup();
        let words = vec![0; domain.len().div_ceil(64)];
        Self {
            domain: domain.into(),
            words,
            touched: Vec::new(),
        }
    }
    fn add(&mut self, index: usize, bits: u64) {
        debug_assert_ne!(bits, 0);
        if self.words[index] == 0 {
            self.touched.push(index);
        }
        self.words[index] |= bits;
    }
    pub(crate) fn knows(&self, e: Observation) -> bool {
        self.domain.binary_search(&e).is_ok()
    }
    pub(crate) fn insert(&mut self, e: Observation) {
        let index = self
            .domain
            .binary_search(&e)
            .expect("local effect missing from domain");
        self.add(index / 64, 1 << (index % 64));
    }
    pub(crate) fn extend(&mut self, child: &Effects) {
        debug_assert!(Arc::ptr_eq(&self.domain, &child.domain));
        for c in child.chunks.iter() {
            self.add(c.index, c.bits);
        }
    }
    pub(crate) fn finish(&mut self) -> Effects {
        self.touched.sort_unstable();
        let chunks = self
            .touched
            .drain(..)
            .map(|index| Chunk {
                index,
                bits: std::mem::take(&mut self.words[index]),
            })
            .collect();
        Effects {
            domain: self.domain.clone(),
            chunks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Site;
    use imre_ir::{Func, Value};

    fn item(id: usize) -> Observation {
        Observation::Allocate(Site::new(Func::at(id / 17), Value::at(id % 17)))
    }
    #[test]
    fn repeated_diamonds_match_sorted_set_union() {
        let direct: Vec<BTreeSet<_>> = (0..181)
            .map(|i| {
                (0..=i % 7)
                    .map(|j| item((i * 127 + j * 11) % 511))
                    .collect()
            })
            .collect();
        let mut builder = Union::new(&direct);
        let mut reference: Vec<BTreeSet<_>> = vec![];
        let mut rows: Vec<Effects> = vec![];
        for (i, local) in direct.iter().enumerate() {
            let mut expected = local.clone();
            for &e in local {
                builder.insert(e);
            }
            for d in [1, 3, 7, 19, 23] {
                if let Some(j) = i.checked_sub(d) {
                    expected.extend(&reference[j]);
                    builder.extend(&rows[j]);
                    builder.extend(&rows[j]);
                }
            }
            let row = builder.finish();
            assert!(row.iter().eq(expected.iter()));
            for n in 0..=511 {
                assert_eq!(row.contains(&item(n)), expected.contains(&item(n)));
            }
            assert_eq!(builder.finish(), Effects::default());
            rows.push(row);
            reference.push(expected);
        }
    }

    #[test]
    fn equality_is_independent_of_ids_and_unrelated_observations() {
        let mut small = Union::new(&[BTreeSet::from([item(64)])]);
        let mut large = Union::new(&[(0..=129).map(item).collect()]);
        small.insert(item(64));
        large.insert(item(64));
        let single = small.finish();
        assert_eq!(single, large.finish());
        large.insert(item(0));
        assert_ne!(single, large.finish());
    }
}
