//! In-place operations share the list's ordinary typed buffer. Comparisons
//! have no callbacks and never observe or invalidate a temporary borrow.
use super::*;
use crate::Word;
use imre_ast::Heap;
use smallvec::SmallVec;
use std::cmp::Ordering;

/// # Safety
/// Root both words of the same scalar or flat ordered tuple layout.
unsafe fn compare(kind: u32, a: Word, b: Word) -> Ordering {
    match kind {
        // SAFETY: flat tuples never need to allocate a traversal stack.
        6 => unsafe { values::tuple_order(a as *const Word, b as *const Word) }
            .expect("flat ordered keys"),
        // Only the mutation operations admit floats. Both strict comparisons
        // are false when either operand is a NaN.
        7 => f64::from_bits(a as u64)
            .partial_cmp(&f64::from_bits(b as u64))
            .unwrap_or(Ordering::Equal),
        // SAFETY: the remaining kinds are ordered scalars.
        _ => unsafe { stdlib::compare_key(kind, a, b) },
    }
}

fn rise<T>(heap: &mut [T], root: usize, mut pos: usize, less: &impl Fn(&T, &T) -> bool) {
    while pos > root {
        let parent = (pos - 1) / 2;
        if !less(&heap[pos], &heap[parent]) {
            break;
        }
        heap.swap(parent, pos);
        pos = parent;
    }
}

// Python exposes the exact heap array. Move children to the root first,
// preferring the right child on ties, then place the original value.
fn repair<T>(heap: &mut [T], root: usize, less: &impl Fn(&T, &T) -> bool) {
    let mut pos = root;
    while pos < heap.len() / 2 {
        let mut child = 2 * pos + 1;
        if child + 1 < heap.len() && !less(&heap[child], &heap[child + 1]) {
            child += 1;
        }
        heap.swap(pos, child);
        pos = child;
    }
    rise(heap, root, pos, less);
}

fn heapify<T>(heap: &mut [T], less: &impl Fn(&T, &T) -> bool) {
    for pos in (0..heap.len() / 2).rev() {
        repair(heap, pos, less);
    }
}

fn mutate<T, A: smallvec::Array<Item = T>>(
    heap: &mut SmallVec<A>,
    op: Heap,
    acquire: impl FnOnce() -> T,
    less: impl Fn(&T, &T) -> bool,
) -> Result<Option<T>, Error> {
    let removed = match op {
        Heap::Heapify => {
            heapify(heap, &less);
            return Ok(None);
        }
        Heap::Push => {
            heap.try_reserve(1).map_err(|_| Error::memory_error())?;
            let pos = heap.len();
            heap.push(acquire());
            rise(heap, 0, pos, &less);
            return Ok(None);
        }
        Heap::Pop | Heap::Replace if heap.is_empty() => {
            return Err(Error::new(Kind::IndexError, "index out of range"));
        }
        Heap::Pop => heap.swap_remove(0),
        Heap::Replace | Heap::PushPop => {
            let item = acquire();
            if op == Heap::PushPop && (heap.is_empty() || !less(&heap[0], &item)) {
                return Ok(Some(item));
            }
            std::mem::replace(&mut heap[0], item)
        }
        Heap::Select | Heap::Merge => unreachable!("checked heap mutation"),
    };
    repair(heap, 0, &less);
    Ok(Some(removed))
}

/// # Safety
/// Root the exact list and incoming item, with no active storage borrows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_heap_mutate(
    list: *const (),
    kind: u32,
    item: Word,
    op: Heap,
    max: u32,
) -> Word {
    // SAFETY: incoming and stored words have the checked representation.
    // Swaps preserve ownership and the result transfers the removed owner.
    let result = unsafe {
        // An ordinary list write can bypass heapify. Detect an unordered
        // comparison on the sift path without rescanning the entire heap.
        let invalid = std::cell::Cell::new(false);
        let less = |a, b| {
            let order = if kind == 6 {
                let Some(order) = values::tuple_order(a as *const Word, b as *const Word) else {
                    invalid.set(true);
                    return false;
                };
                order
            } else {
                compare(kind, a, b)
            };
            if max == 0 {
                order.is_lt()
            } else {
                order.is_gt()
            }
        };
        if kind == 2 {
            (*list.cast::<List>()).0.with_mut(|heap| {
                mutate(
                    heap,
                    op,
                    || (*Int::borrow(item)).clone(),
                    |a, b| less(a.0, b.0),
                )
                .map(|v| v.map_or(0, Int::into_raw))
            })
        } else {
            object(list.cast()).0.with_mut(|storage| {
                let words = storage.sequence_mut()?;
                words.check_kind(kind);
                if kind == 6 {
                    if op == Heap::Heapify {
                        values::check_priorities(&words.values)?;
                    } else {
                        if let Some(root) = words.values.first() {
                            values::check_priorities(std::slice::from_ref(root))?;
                        }
                        if op != Heap::Pop {
                            values::check_priorities(&[item])?;
                        }
                    }
                }
                let out = mutate(
                    &mut words.values,
                    op,
                    || WordKind::new(kind).acquire(item).into_word(),
                    |a, b| less(*a, *b),
                )?;
                words.update_header();
                if invalid.get() {
                    if let Some(word) = out {
                        WordKind::new(kind).release(word);
                    }
                    return Err(values::nan_priority());
                }
                Ok(out.unwrap_or(0))
            })
        }
    };
    finish(result, 0)
}

// Keep the worst candidate at the root. Indices break ties stably and
// avoid acquiring references to candidates that will be discarded.
fn select(
    len: usize,
    n: usize,
    cmp: impl Fn(usize, usize) -> Ordering,
) -> Result<Vec<usize>, Error> {
    let n = n.min(len);
    let mut indices = Vec::new();
    indices
        .try_reserve_exact(n)
        .map_err(|_| Error::memory_error())?;
    indices.extend(0..n);
    let order = |a: &usize, b: &usize| cmp(*a, *b).then_with(|| a.cmp(b));
    if n > 0 && n < len {
        let worse = |a: &usize, b: &usize| order(a, b).is_gt();
        heapify(&mut indices, &worse);
        for i in n..len {
            if worse(&indices[0], &i) {
                indices[0] = i;
                repair(&mut indices, 0, &worse);
            }
        }
    }
    indices.sort_unstable_by(order);
    Ok(indices)
}

/// # Safety
/// Root the exact list of totally ordered elements and integer size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_heap_select(
    list: *const (),
    kind: u32,
    n: Word,
    largest: u32,
) -> *const () {
    // SAFETY: no comparator or allocation can call back into the input list.
    let result = unsafe {
        let count = if stdlib::compare_int(n, 1).is_lt() {
            0
        } else {
            crate::signed_index(&Int::borrow(n)).unwrap_or(isize::MAX) as usize
        };
        let cmp = |a, b| {
            let order = compare(kind, a, b);
            if largest == 0 { order } else { order.reverse() }
        };
        if kind == 2 {
            (*list.cast::<List>()).0.with(|xs| {
                let indices = select(xs.len(), count, |a, b| cmp(xs[a].0, xs[b].0))?;
                let mut output = Vec::new();
                output
                    .try_reserve_exact(indices.len())
                    .map_err(|_| Error::memory_error())?;
                output.extend(indices.into_iter().map(|i| xs[i].clone()));
                let owner = crate::try_new_list(output).map_err(|_| Error::memory_error())?;
                Ok(crate::ListOwner::into_raw(owner).cast())
            })
        } else {
            object(list.cast()).0.with(|storage| {
                let xs = storage.sequence()?;
                xs.check_kind(kind);
                let indices = select(xs.values.len(), count, |a, b| {
                    cmp(xs.values[a], xs.values[b])
                })?;
                let mut output = Words::new(kind);
                output
                    .values
                    .try_reserve_exact(indices.len())
                    .map_err(|_| Error::memory_error())?;
                for i in indices {
                    output
                        .values
                        .push(xs.kind.acquire(xs.values[i]).into_word());
                }
                Ok(crate::ObjectOwner::into_raw(output.into_object()).cast())
            })
        }
    };
    finish(result, std::ptr::null())
}

/// The previous winner is advanced only when the consumer resumes. Each
/// buffered head remains independent of subsequent writes through list aliases.
pub(in crate::objects) struct Merge {
    lists: Vec<OwnedWord>,
    heap: Vec<Head>,
    reverse: bool,
}

struct Head {
    item: OwnedWord,
    source: usize,
    index: usize,
}

impl Merge {
    pub(super) fn next(&mut self) -> ItemResult {
        let result = self.advance();
        if !matches!(result, Ok(Some(_))) {
            self.lists.clear();
            self.heap.clear();
        }
        result
    }

    fn advance(&mut self) -> ItemResult {
        let less = |a: &Head, b: &Head| {
            // SAFETY: all sources share the same checked ordering and every
            // head owns the exact word independently of its source list.
            let cmp = unsafe { compare(a.item.kind.raw(), a.item.word, b.item.word) };
            let order = if self.reverse { cmp.reverse() } else { cmp };
            order.then(a.source.cmp(&b.source)).is_lt()
        };
        if let Some(head) = self.heap.first_mut() {
            head.index += 1;
            if let Some(item) = sources::Sequence::item_at(&self.lists[head.source], head.index)? {
                head.item = item;
            } else {
                self.heap.swap_remove(0);
            }
            repair(&mut self.heap, 0, &less);
        } else {
            self.heap
                .try_reserve_exact(self.lists.len())
                .map_err(|_| Error::memory_error())?;
            for (source, list) in self.lists.iter().enumerate() {
                if let Some(item) = sources::Sequence::item_at(list, 0)? {
                    self.heap.push(Head {
                        item,
                        source,
                        index: 0,
                    });
                }
            }
            heapify(&mut self.heap, &less);
        }
        Ok(self.heap.first().map(|head| head.item.clone()))
    }
}

/// # Safety
/// The array holds count rooted list words with the same exact ordered layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_heap_merge(
    lists: *const Word,
    count: Word,
    kind: u32,
    reverse: u32,
) -> *const Object {
    let mut owners = Vec::new();
    let count = crate::usize_of(count);
    if owners.try_reserve_exact(count).is_err() {
        return Error::memory_error().returning(std::ptr::null());
    }
    // SAFETY: the compiler roots every source until this function returns.
    unsafe {
        for &word in std::slice::from_raw_parts(lists, count) {
            owners.push(WordKind::new(kind).acquire(word));
        }
    }
    crate::ObjectOwner::into_raw(adapter(Adapter::HeapMerge(RefCell::new(Merge {
        lists: owners,
        heap: Vec::new(),
        reverse: reverse != 0,
    }))))
}
