//! Weak identity keys for files and records, including typed record hash/equality.
use super::{
    Int, Object, Storage, finish_object, object,
    records::weak::{Subscriptions, WeakRecord},
    words::{OwnedWord, WordKind},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Default)]
pub(super) struct Table(RefCell<HashMap<usize, Entry>>, RefCell<Slots>);

enum Key {
    Record(WeakRecord),
    File(std::rc::Weak<Subscriptions>),
}

impl Key {
    fn is_live(&self) -> bool {
        match self {
            Self::Record(key) => key.is_live(),
            Self::File(key) => key.strong_count() != 0,
        }
    }

    fn notify_on_drop(&self, notify: &Rc<dyn Fn()>) {
        match self {
            Self::Record(key) => key.notify_on_drop(notify),
            Self::File(key) => {
                if let Some(anchor) = key.upgrade() {
                    anchor.subscribe(notify);
                }
            }
        }
    }
}

struct Entry {
    key: Key,
    value: OwnedWord,
    _subscription: Rc<dyn Fn()>,
}

fn table(handle: &Object) -> Rc<Table> {
    // SAFETY: the storage is read only to clone the table handle. The borrow
    // ends before any operation that might release a value or notify observers.
    unsafe {
        handle.0.with(|storage| match storage {
            Storage::WeakKeyDict(dict) => dict.clone(),
            _ => unreachable!("expected a weak key dictionary"),
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_weak_dict_new() -> *const Object {
    finish_object(Ok(Storage::WeakKeyDict(Rc::default())))
}

/// # Safety
/// The compiler roots the dictionary and the identity-keyed record through this call.
/// The value is a borrowed word of the table's exact value kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_dict_set(
    dict: *const Object,
    record: *const usize,
    word: usize,
    kind: u32,
) {
    // SAFETY: all three operands are rooted by the caller. Acquire before replacing.
    let (table, key, value) = unsafe {
        (
            table(object(dict)),
            WeakRecord::new(record),
            WordKind::new(kind).acquire(word),
        )
    };
    set_identity(table, record.addr(), Key::Record(key), value);
}

/// # Safety
/// Root a weak dictionary, an exact native stream and a borrowed value of
/// the specified word kind. Closing the stream does not destroy its identity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_dict_set_file(
    dict: *const Object,
    file: *const Object,
    word: usize,
    kind: u32,
) {
    // SAFETY: install only the lazy anchor under this short exclusive
    // borrow. No notifications or value releases occur while it is held.
    let key = unsafe { object(file).0.with_mut(|s| s.file_mut().weak_key()) };
    // SAFETY: the compiler roots the table and value throughout the call.
    let (table, value) = unsafe { (table(object(dict)), WordKind::new(kind).acquire(word)) };
    set_identity(table, file.addr(), Key::File(key), value);
}

fn set_identity(table: Rc<Table>, id: usize, key: Key, value: OwnedWord) {
    // Addresses are indices only. The observer invalidates an entry before reuse.
    let owner = Rc::downgrade(&table);
    let notify: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(table) = owner.upgrade() {
            let removed = {
                let mut entries = table.0.borrow_mut();
                if entries.get(&id).is_some_and(|entry| !entry.key.is_live()) {
                    entries.remove(&id)
                } else {
                    None
                }
            };
            // A value can itself be another key. Never release with a live borrow.
            drop(removed);
        }
    });
    key.notify_on_drop(&notify);
    let old = table.0.borrow_mut().insert(
        id,
        Entry {
            key,
            value,
            _subscription: notify,
        },
    );
    drop(old);
}

/// # Safety
/// The caller roots a weak dictionary and a live identity key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_dict_contains(
    dict: *const Object,
    record: *const usize,
) -> bool {
    // SAFETY: no owner escapes the rooted handle during this borrow.
    let table = table(unsafe { object(dict) });
    table
        .0
        .borrow()
        .get(&record.addr())
        .is_some_and(|entry| entry.key.is_live())
}

/// # Safety
/// The caller roots both pointers. The return transfers one owner or zero for None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_dict_get(dict: *const Object, record: *const usize) -> usize {
    // SAFETY: the compiler passes a live weak dictionary.
    let table = table(unsafe { object(dict) });
    table
        .0
        .borrow()
        .get(&record.addr())
        .filter(|entry| entry.key.is_live())
        .map_or(0, |entry| entry.value.clone().into_word())
}

/// # Safety
/// The caller roots a weak dictionary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_dict_len(dict: *const Object) -> usize {
    // SAFETY: the handle remains live through the size read.
    let table = table(unsafe { object(dict) });
    Int::from_usize(table.0.borrow().len() + table.1.borrow().live).into_raw()
}

// A custom-key probe owns the table, never a key. The compiler roots one
// candidate at a time while making an ordinary checked call to __eq__.
use std::cell::Cell;

struct Hashed {
    key: WeakRecord,
    hash: usize,
    value: OwnedWord,
    index: Rc<Cell<usize>>,
    _subscription: Rc<dyn Fn()>,
}

struct Slots {
    // None ends a search. An index with a vacant entry is a tombstone.
    indices: Vec<Option<usize>>,
    entries: Vec<Option<Hashed>>,
    generation: usize,
    live: usize,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            indices: vec![None; 8],
            entries: Vec::new(),
            generation: 0,
            live: 0,
        }
    }
}

impl Slots {
    fn insert(&mut self, entry: Hashed) {
        let mut pos = entry.hash;
        let mut perturb = pos;
        let mask = self.indices.len() - 1;
        while self.indices[pos & mask].is_some_and(|i| self.entries[i].is_some()) {
            perturb >>= 5;
            pos = pos.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb);
        }
        entry.index.set(self.entries.len());
        self.indices[pos & mask] = Some(self.entries.len());
        self.entries.push(Some(entry));
        self.live += 1;
    }

    fn reserve(&mut self) {
        if self.entries.len() < self.indices.len() * 2 / 3 {
            return;
        }
        let size = (self.live * 3).max(8).next_power_of_two();
        self.generation = self.generation.wrapping_add(1);
        self.indices = vec![None; size];
        self.live = 0;
        // Preserve insertion order across a CPython-style compact table resize.
        for entry in std::mem::take(&mut self.entries).into_iter().flatten() {
            self.insert(entry);
        }
    }
}

pub(super) struct Probe {
    dict: Rc<Table>,
    hash: usize,
    pos: Cell<usize>,
    perturb: Cell<usize>,
    generation: Cell<usize>,
    current: Cell<Option<usize>>,
}

fn probe(handle: &Object) -> Rc<Probe> {
    // SAFETY: no effects or reentry during the short handle clone.
    unsafe {
        handle.0.with(|s| match s {
            Storage::WeakProbe(p) => p.clone(),
            _ => unreachable!("expected weak table probe"),
        })
    }
}

/// # Safety
/// Input is a rooted integer returned by the Python hash slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_slot_hash(word: usize) -> usize {
    // SAFETY: the compiled call keeps the integer alive.
    let n = unsafe { Int::borrow(word) };
    let value = n
        .to_i64()
        .unwrap_or_else(|| crate::python_hash::integer_hash(&n));
    Int::from(if value == -1 { -2i64 } else { value }).into_raw()
}

/// # Safety
/// Input handles are a live dictionary and a normalized native hash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_probe(dict: *const Object, word: usize) -> *const Object {
    // SAFETY: both operands stay rooted through construction.
    let (dict, hash) = unsafe {
        (
            table(object(dict)),
            Int::borrow(word).to_i64().unwrap() as usize,
        )
    };
    finish_object(Ok(Storage::WeakProbe(Rc::new(Probe {
        dict,
        hash,
        pos: Cell::new(hash),
        perturb: Cell::new(hash),
        generation: Cell::new(0),
        current: Cell::new(None),
    }))))
}

/// # Safety
/// The caller roots the probe and expects its exact record type, or zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_probe_next(handle: *const Object) -> usize {
    // SAFETY: compiler provides the current probe.
    let p = probe(unsafe { object(handle) });
    let slots = p.dict.1.borrow();
    p.current.set(None);
    while let Some(i) = slots.indices[p.pos.get() & (slots.indices.len() - 1)] {
        p.perturb.set(p.perturb.get() >> 5);
        p.pos.set(
            p.pos
                .get()
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(p.perturb.get()),
        );
        if let Some(e) = &slots.entries[i]
            && e.hash == p.hash
            && let Some(key) = e.key.upgrade()
        {
            p.generation.set(slots.generation);
            p.current.set(Some(i));
            return key as usize;
        }
    }
    0
}

/// Equality executes outside the table borrow. The candidate is rooted until
/// this check, so only compaction can invalidate its entry number. In that
/// case discard the comparison and restart using the original query hash.
///
/// # Safety
/// Caller roots the probe and the record returned by the preceding step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_probe_match(handle: *const Object, equal: bool) -> bool {
    // SAFETY: the probe is an owning temporary of this lookup.
    let p = probe(unsafe { object(handle) });
    if p.generation.get() == p.dict.1.borrow().generation {
        return equal;
    }
    p.pos.set(p.hash);
    p.perturb.set(p.hash);
    p.current.set(None);
    false
}

/// # Safety
/// Caller supplies a completed probe and consumes the optional owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_probe_get(handle: *const Object) -> usize {
    // SAFETY: the compiler roots a completed probe.
    let p = probe(unsafe { object(handle) });
    let slots = p.dict.1.borrow();
    p.current
        .get()
        .and_then(|i| slots.entries[i].as_ref())
        .map_or(0, |e| e.value.clone().into_word())
}

/// # Safety
/// Caller roots the completed probe, exact source record and typed value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_weak_probe_set(
    handle: *const Object,
    key: *const usize,
    word: usize,
    kind: u32,
) {
    // SAFETY: borrow the probe and acquire a fresh owner before replacement.
    let (p, value) = unsafe { (probe(object(handle)), WordKind::new(kind).acquire(word)) };
    if let Some(i) = p.current.get() {
        let old = {
            let mut slots = p.dict.1.borrow_mut();
            let existing = slots.entries[i]
                .as_mut()
                .expect("comparison holds the original key");
            std::mem::replace(&mut existing.value, value)
        };
        drop(old);
        return;
    }
    // SAFETY: the incoming record is still rooted. Only a miss adds an observer.
    let key = unsafe { WeakRecord::new(key) };
    let owner = Rc::downgrade(&p.dict);
    let index = Rc::new(Cell::new(0usize));
    let token = index.clone();
    let notify: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(dict) = owner.upgrade() {
            let old = {
                let mut slots = dict.1.borrow_mut();
                let entry = slots.entries[token.get()].take();
                if entry.is_some() {
                    slots.live -= 1;
                }
                entry
            };
            drop(old);
        }
    });
    key.notify_on_drop(&notify);
    let mut slots = p.dict.1.borrow_mut();
    slots.reserve();
    slots.insert(Hashed {
        key,
        hash: p.hash,
        value,
        index,
        _subscription: notify,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BytesOwner, ObjectOwner};

    fn buffer() -> ObjectOwner {
        crate::objects::files::FileState::memory(BytesOwner::new(Vec::new()))
    }

    fn dictionary() -> ObjectOwner {
        // SAFETY: creation transfers the table's only owner.
        unsafe { ObjectOwner::from_raw(imre_weak_dict_new()) }
    }

    fn insert(dict: &ObjectOwner, key: &ObjectOwner, value: &ObjectOwner) {
        // SAFETY: all owners stay live, and the value is a native Object.
        unsafe {
            imre_weak_dict_set_file(
                ObjectOwner::as_ptr(dict),
                ObjectOwner::as_ptr(key),
                ObjectOwner::as_ptr(value) as usize,
                5,
            );
        }
    }

    #[test]
    fn file_notifications_release_values_outside_table_borrows() {
        let dict = dictionary();
        let first = buffer();
        let second = buffer();
        let last = buffer();
        insert(&dict, &first, &second);
        insert(&dict, &second, &last);
        assert_eq!(ObjectOwner::strong_count(&first), 1);
        assert_eq!(ObjectOwner::strong_count(&second), 2);
        drop(second);
        assert_eq!(table(&dict).0.borrow().len(), 2);
        drop(first);
        assert!(table(&dict).0.borrow().is_empty());
        assert_eq!(ObjectOwner::strong_count(&last), 1);
    }

    #[test]
    fn replacing_and_dropping_observers_cancels_old_subscriptions() {
        let a = dictionary();
        let b = dictionary();
        let key = buffer();
        let original = buffer();
        let replacement = buffer();
        insert(&a, &key, &original);
        insert(&b, &key, &original);
        insert(&a, &key, &replacement);
        assert_eq!(ObjectOwner::strong_count(&original), 2);
        drop(b);
        assert_eq!(ObjectOwner::strong_count(&original), 1);
        assert_eq!(ObjectOwner::strong_count(&replacement), 2);
        drop(key);
        assert!(table(&a).0.borrow().is_empty());
        assert_eq!(ObjectOwner::strong_count(&replacement), 1);
    }
}
