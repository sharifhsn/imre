//! Trial deletion for slotted classes, traced tuples, captures and function attributes.
//!
//! The compiler marks only fields that belong to a strongly connected
//! component. A registry borrows live record addresses without retaining
//! them. At a compiler safe point, subtract the component's internal owners
//! and mark everything reachable from a remaining root. Lists and mappings
//! are vertices, so an external alias protects their contents. No refcount
//! or field changes until the complete traversal has succeeded.

use super::{Header, PENDING_RELEASES, RecordDescriptor, WordKind, descriptor};
use crate::objects::{Storage, typing, unions};
use crate::{ObjectOwner, objects::Object};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::ManuallyDrop;
use std::ops::Range;

const TRACED_CLASS: u32 = 1 << 13;
const TRACED_CAPTURES: u32 = 1 << 14;
const TRACED_FIELD: u32 = 1 << 3;
const MIN_INTERVAL: usize = 256;

#[derive(Default)]
struct Registry {
    records: HashSet<*const usize>,
    threshold: usize,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

pub(super) fn tracked(layout: &RecordDescriptor) -> bool {
    typing::owned_list_slot(layout).is_some()
        || layout
            .display_semantics()
            .is_some_and(|s| s.flags & TRACED_CLASS != 0)
}

pub(super) fn register(payload: *const usize) -> bool {
    REGISTRY
        .try_with(|cell| {
            let mut registry = cell.borrow_mut();
            if registry.threshold == 0 {
                registry.threshold = MIN_INTERVAL;
            }
            registry.records.try_reserve(1).is_ok() && registry.records.insert(payload)
        })
        .unwrap_or(false)
}

pub(super) fn unregister(payload: *const usize) {
    // A thread-local owner may be released after the registry itself.
    let _ = REGISTRY.try_with(|cell| {
        let removed = cell.borrow_mut().records.remove(&payload);
        debug_assert!(removed);
    });
}

#[derive(Clone, Copy)]
enum Target {
    Record(*const usize),
    Container(*const Object),
}

struct Vertex {
    target: Target,
    external: usize,
    edges: Range<usize>,
    live: bool,
}

/// Each recorded word is still owned by its slot during the trial.
struct Link {
    from: usize,
    to: usize,
    slot: *mut usize,
    kind: WordKind,
    word: usize,
}

#[derive(Default)]
struct Graph {
    // Only a function's dictionary can require traversal through unmarked
    // records (including a callable's context). Such records are borrowed
    // vertices, never additional candidates for destructive clearing.
    follow_owners: bool,
    ids: HashMap<usize, usize>,
    nodes: Vec<Vertex>,
    edges: Vec<usize>,
    links: Vec<Link>,
}

impl Graph {
    fn insert(&mut self, key: usize, target: Target, external: usize) -> Option<usize> {
        if let Some(&id) = self.ids.get(&key) {
            return Some(id);
        }
        self.nodes.try_reserve(1).ok()?;
        self.ids.try_reserve(1).ok()?;
        let id = self.nodes.len();
        self.nodes.push(Vertex {
            target,
            external,
            edges: 0..0,
            live: false,
        });
        self.ids.insert(key, id);
        Some(id)
    }

    /// Each word contributes exactly one owned reference. A detachable
    /// slot is supplied only for a marked field or a private attribute
    /// dictionary. All other edges participate solely in reachability.
    unsafe fn edge(
        &mut self,
        from: usize,
        slot: Option<*mut usize>,
        kind: WordKind,
        word: usize,
    ) -> Option<()> {
        if word == 0 {
            return Some(());
        }
        let (raw, tag) = if kind.base() == 9 {
            unions::member(word)
        } else {
            (word, kind)
        };
        let to = match tag.base() {
            6 | 12..=14 => {
                if let Some(&id) = self.ids.get(&raw) {
                    id
                } else if self.follow_owners {
                    let record = raw as *const usize;
                    // SAFETY: all four representations use the same record
                    // ownership ABI. The outgoing word roots this payload.
                    let count = unsafe { (*record.cast::<Header>().sub(1)).references.get() };
                    self.insert(raw, Target::Record(record), count)?
                } else {
                    return Some(());
                }
            }
            5 if slot.is_some() || self.follow_owners => {
                let pointer = raw as *const Object;
                // SAFETY: this rooted field owns an exact object handle. Borrow
                // its strong count without acquiring a temporary reference.
                let owner = ManuallyDrop::new(unsafe { ObjectOwner::from_raw(pointer) });
                self.insert(
                    raw,
                    Target::Container(pointer),
                    ObjectOwner::strong_count(&owner),
                )?
            }
            // Scalars never retain another record or container.
            _ if self.follow_owners && slot.is_none() => return Some(()),
            _ => return None,
        };
        self.nodes[to].external = self.nodes[to].external.checked_sub(1)?;
        self.edges.try_reserve(1).ok()?;
        self.edges.push(to);
        if let Some(slot) = slot {
            self.links.try_reserve(1).ok()?;
            self.links.push(Link {
                from,
                to,
                slot,
                kind,
                word,
            });
        }
        Some(())
    }

    /// All registered payloads and their current owners remain alive and
    /// immobile until this read-only snapshot is complete.
    unsafe fn visit(&mut self, id: usize) -> Option<()> {
        let begin = self.edges.len();
        match self.nodes[id].target {
            Target::Record(record) => {
                // SAFETY: registered and discovered records remain rooted
                // by the snapshot's owners. A zeroed partial field is inert.
                let layout = unsafe { descriptor(record) };
                let lists = typing::owned_list_slot(layout);
                let traced = layout
                    .display_semantics()
                    .filter(|meta| meta.flags & TRACED_CLASS != 0);
                for index in 0..layout.length {
                    // SAFETY: marked classes have metadata at every physical
                    // offset. Internal records need only their destruction ABI.
                    unsafe {
                        let detach = lists == Some(index)
                            || traced.is_some_and(|meta| {
                                (*meta.fields.add(index)).flags & TRACED_FIELD != 0
                            });
                        if !detach && !self.follow_owners {
                            continue;
                        }
                        let kind = WordKind::new(layout.kinds.add(index).read());
                        // In particular do not interpret a callable's raw
                        // entry pointer or hidden scalar as an owned word.
                        if !detach && !matches!(kind.base(), 5 | 6 | 9 | 12..=14) {
                            continue;
                        }
                        let slot = record.add(index).cast_mut();
                        self.edge(
                            id,
                            detach.then_some(slot),
                            kind,
                            kind.read_record_field(slot),
                        )?;
                    }
                }
            }
            Target::Container(pointer) => {
                let follow_owners = self.follow_owners;
                // SAFETY: the enclosing fields root this container. No mutable
                // storage borrow spans a compiler safe point. The callback
                // only inspects word tags and writes private graph buffers.
                let complete = unsafe {
                    (*pointer).0.with(|storage| {
                        let mut visit = |kind, word| self.edge(id, None, kind, word).is_some();
                        match storage {
                            Storage::Sequence(seq) => {
                                seq.values.iter().all(|&word| visit(seq.kind, word))
                            }
                            Storage::Dictionary(dict) => dict.trace_values(visit),
                            Storage::ObjectValue(value) if follow_owners => {
                                visit(value.kind, value.word)
                            }
                            // Unknown owners, dictionary keys and native
                            // resources are opaque. Their references remain
                            // in external counts, conservatively keeping any
                            // targets alive. Never run a Python iterator here.
                            _ => follow_owners,
                        }
                    })
                };
                if !complete {
                    return None;
                }
            }
        }
        self.nodes[id].edges = begin..self.edges.len();
        Some(())
    }

    /// Only returns links whose owners and targets are both unreachable.
    unsafe fn unreachable(mut self, records: &HashSet<*const usize>) -> Option<Vec<Link>> {
        for &record in records {
            // SAFETY: the registry contains exactly the live traced allocations.
            let count = unsafe { (*record.cast::<Header>().sub(1)).references.get() };
            // SAFETY: registry membership guarantees a live descriptor.
            let layout = unsafe { descriptor(record) };
            // A bound method and its partial frame may have external owners.
            // Count each real record rather than treating a capture as a
            // direct back edge from the class to itself.
            self.follow_owners |= typing::owned_list_slot(layout).is_some()
                || layout
                    .display_semantics()
                    .is_some_and(|s| s.flags & TRACED_CAPTURES != 0);
            self.insert(record as usize, Target::Record(record), count)?;
        }
        let mut id = 0;
        // Visiting a vertex can discover more records and containers.
        while id < self.nodes.len() {
            // SAFETY: no ownership changes during this traversal.
            unsafe { self.visit(id) }?;
            id += 1;
        }

        let mut work = Vec::new();
        work.try_reserve(self.nodes.len()).ok()?;
        for (id, node) in self.nodes.iter_mut().enumerate() {
            if node.external > 0 {
                node.live = true;
                work.push(id);
            }
        }
        while let Some(from) = work.pop() {
            for &to in &self.edges[self.nodes[from].edges.clone()] {
                if !self.nodes[to].live {
                    self.nodes[to].live = true;
                    work.push(to);
                }
            }
        }
        self.links
            .retain(|link| !self.nodes[link.from].live && !self.nodes[link.to].live);
        Some(self.links)
    }
}

/// Collect only at generated safe points, after global cleanup or just
/// before a traced allocation. A failed trial leaves all owners untouched.
///
/// # Safety
/// Every borrowed value must remain rooted. No mutable storage reference
/// may span the call, and all traced record layouts must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_collect_cycles(force: bool) {
    if !PENDING_RELEASES.get().is_null() {
        return;
    }
    let links = REGISTRY
        .try_with(|cell| {
            let mut registry = cell.borrow_mut();
            let count = registry.records.len();
            if count == 0 || (!force && count < registry.threshold) {
                return None;
            }
            registry.threshold = count.saturating_mul(2).max(MIN_INTERVAL);
            // SAFETY: only the owning thread can mutate this registry. No
            // object is released while borrowing the live allocation set.
            unsafe { Graph::default().unreachable(&registry.records) }
        })
        .ok()
        .flatten();
    let Some(links) = links else { return };
    // Transfer all affected words away from their slots before releasing
    // any of them. The normal release queue can now drain each owner once,
    // including duplicate edges and owners of the very same container.
    for link in &links {
        // SAFETY: the unreachable record is still live, and each physical
        // field occurs exactly once. Zero is its cleanup sentinel.
        unsafe { link.slot.write_bytes(0, 1) };
    }
    for link in links {
        // SAFETY: this word now owns the reference transferred from its slot.
        unsafe { link.kind.release(link.word) };
    }
    let _ = REGISTRY.try_with(|cell| {
        let mut registry = cell.borrow_mut();
        registry.threshold = registry.records.len().saturating_mul(2).max(MIN_INTERVAL);
    });
}

#[cfg(test)]
mod tests {
    use super::super::{
        RecordField, RecordSemantics, imre_record_new, imre_record_release,
        imre_record_shallow_copy, tests::replace, weak::WeakRecord,
    };
    use super::*;
    use crate::objects::{
        imre_object_release, imre_seq_append, imre_seq_new,
        mappings::{imre_dict_new, imre_dict_set},
    };

    fn check(kinds: &[u32], body: impl FnOnce(&RecordDescriptor)) {
        let fields: Vec<_> = kinds
            .iter()
            .map(|_| RecordField {
                name: b"edge".as_ptr(),
                name_len: 4,
                flags: TRACED_FIELD,
            })
            .collect();
        let metadata = RecordSemantics {
            kind: 0,
            flags: TRACED_CLASS,
            name: b"Link".as_ptr(),
            name_len: 4,
            qualified_name: b"Link".as_ptr(),
            qualified_name_len: 4,
            fields: fields.as_ptr(),
        };
        let layout = RecordDescriptor {
            length: kinds.len(),
            kinds: kinds.as_ptr(),
            semantics: &metadata,
        };
        body(&layout);
        REGISTRY.with(|registry| assert!(registry.borrow().records.is_empty()));
    }

    const CALLBACK: &RecordDescriptor = &RecordDescriptor {
        length: 2,
        kinds: [0, 6].as_ptr(),
        semantics: std::ptr::null(),
    };

    #[test]
    fn private_lists_trace_through_aliases_and_callback_records() {
        use crate::StrOwner;
        let key = StrOwner::new(crate::Str::new("handlers"));
        let alias = StrOwner::new(crate::Str::new("others"));
        let name = StrOwner::as_ptr(&key);
        let second = StrOwner::as_ptr(&alias);
        let item_layout = RecordDescriptor {
            length: 3,
            kinds: [262, 9, 5].as_ptr(),
            semantics: std::ptr::null(),
        };
        for owner in 0..4 {
            // SAFETY: descriptors outlive every trial and release. Each
            // function has the two-word unbound ABI and is never invoked.
            // The record owns a nullable callback, a tagged callback and
            // a boxed callback. Two attribute names refer to the same list.
            unsafe {
                let function = imre_record_new(CALLBACK);
                let item = imre_record_new(&item_layout);
                let list = imre_seq_new(6);
                let f = WeakRecord::new(function);
                let i = WeakRecord::new(item);
                typing::imre_typing_declare_function(function, 81, name, name, name, 3, name, true);
                typing::imre_typing_set_function_attr(second, function, 2);
                let boxed = crate::objects::boxed_values::imre_box_value(14, function as usize);
                replace(item, 0, function as usize, 262);
                replace(item, 1, function as usize | 4, 9);
                replace(item, 2, boxed as usize, 5);
                for _ in 0..2 {
                    assert_eq!(imre_seq_append(list, item as usize, 6), 1);
                }
                for key in [name, second] {
                    typing::imre_typing_list_set(list, function, key);
                }
                let previous = StrOwner::from_raw(typing::imre_typing_function_attr(function, 2));
                assert_eq!(StrOwner::as_ptr(&previous), second);
                typing::imre_typing_set_function_attr(name, function, 2);
                if owner != 0 {
                    imre_record_release(function);
                }
                if owner != 1 {
                    imre_record_release(item);
                }
                if owner != 2 {
                    imre_object_release(list);
                }
                if owner != 3 {
                    imre_object_release(boxed);
                }
                imre_record_collect_cycles(true);
                assert!(f.is_live() && i.is_live());
                // The observer is weak. Reacquire a separate owner to
                // verify both dictionary edges before dropping the root.
                let live = f.upgrade().unwrap();
                assert!(typing::imre_typing_list_has(live, name));
                assert!(typing::imre_typing_list_has(live, second));
                imre_record_release(live);
                match owner {
                    0 => imre_record_release(function),
                    1 => imre_record_release(item),
                    2 => imre_object_release(list),
                    _ => imre_object_release(boxed),
                }
                imre_record_collect_cycles(true);
                assert!(!f.is_live() && !i.is_live());
            }
        }
        REGISTRY.with(|registry| assert!(registry.borrow().records.is_empty()));
    }

    #[test]
    fn function_ring_follows_nested_lists_without_cutting_a_live_child() {
        use crate::StrOwner;
        let text = StrOwner::new(crate::Str::new("outputs"));
        let name = StrOwner::as_ptr(&text);
        // SAFETY: the nested list elements are exact list handles and
        // typed callable references. The label keys outlive all mutations.
        unsafe {
            let functions = [
                imre_record_new(CALLBACK),
                imre_record_new(CALLBACK),
                imre_record_new(CALLBACK),
            ];
            for (n, &f) in functions.iter().enumerate() {
                typing::imre_typing_declare_function(
                    f,
                    82 + n as u32,
                    name,
                    name,
                    name,
                    3,
                    name,
                    false,
                );
            }
            let [a, b, leaf] = functions;
            let observers = functions.map(|f| WeakRecord::new(f));
            for (from, to) in [(a, b), (b, a)] {
                let outer = imre_seq_new(5);
                let inner = imre_seq_new(14);
                assert_eq!(imre_seq_append(inner, to as usize, 14), 1);
                assert_eq!(imre_seq_append(inner, leaf as usize, 14), 1);
                assert_eq!(imre_seq_append(outer, inner as usize, 5), 1);
                typing::imre_typing_list_set(outer, from, name);
                imre_object_release(inner);
                imre_object_release(outer);
            }
            imre_record_release(a);
            imre_record_collect_cycles(true);
            assert!(observers.iter().all(WeakRecord::is_live));
            imre_record_release(b);
            imre_record_collect_cycles(true);
            assert!(!observers[0].is_live() && !observers[1].is_live());
            assert!(observers[2].is_live());
            imre_record_release(leaf);
            assert!(!observers[2].is_live());
        }
        REGISTRY.with(|registry| assert!(registry.borrow().records.is_empty()));
    }

    #[test]
    fn trial_retains_descendants_but_releases_an_incoming_cycle() {
        check(&[262, 262], |layout| {
            // SAFETY: each store acquires an optional record owner. The
            // descriptor and all metadata outlive the final release.
            unsafe {
                let live = imre_record_new(layout);
                let first = imre_record_new(layout);
                let second = imre_record_new(layout);
                let live_observer = WeakRecord::new(live);
                let first_observer = WeakRecord::new(first);
                let second_observer = WeakRecord::new(second);
                replace(first, 0, second as usize, 262);
                replace(first, 1, live as usize, 262);
                replace(second, 0, first as usize, 262);
                replace(second, 1, first as usize, 262);
                replace(live, 0, live as usize, 262);
                imre_record_release(first);
                imre_record_collect_cycles(true);
                assert!(first_observer.is_live());
                imre_record_release(second);
                imre_record_collect_cycles(true);
                assert!(!first_observer.is_live());
                assert!(!second_observer.is_live());
                assert!(live_observer.is_live());
                let copy = imre_record_shallow_copy(live);
                assert!(!copy.is_null());
                imre_record_release(live);
                imre_record_collect_cycles(true);
                assert!(live_observer.is_live());
                imre_record_release(copy);
                imre_record_collect_cycles(true);
                assert!(!live_observer.is_live());
            }
        });
    }

    #[test]
    fn each_external_container_keeps_all_duplicate_children_alive() {
        check(&[262, 5, 261, 5], |layout| {
            // SAFETY: the child owns its parent even if construction stops
            // before the remaining fields are assigned. The borrowed list
            // and dictionary use tagged record and nullable record elements.
            unsafe {
                let parent = imre_record_new(layout);
                let child = imre_record_new(layout);
                let observer = WeakRecord::new(parent);
                let child_observer = WeakRecord::new(child);
                let list = imre_seq_new(9);
                let map = imre_dict_new(2, 262);
                replace(child, 0, parent as usize, 262);
                replace(parent, 1, list as usize, 5);
                replace(parent, 2, map as usize, 261);
                replace(parent, 3, list as usize, 5);
                for key in [1, 3] {
                    assert_eq!(imre_seq_append(list, child as usize | 4, 9), 1);
                    assert_eq!(imre_dict_set(map, key, child as usize), 1);
                }
                assert_eq!(imre_dict_set(map, 5, 0), 1);
                imre_record_release(parent);
                imre_record_release(child);
                imre_record_collect_cycles(true);
                assert!(observer.is_live() && child_observer.is_live());
                imre_object_release(list);
                imre_record_collect_cycles(true);
                assert!(observer.is_live() && child_observer.is_live());
                imre_object_release(map);
                imre_record_collect_cycles(true);
                assert!(!observer.is_live() && !child_observer.is_live());
            }
        });
    }

    #[test]
    fn nullable_union_index_roots_two_distinct_record_layouts() {
        check(&[265, 5], |branch| {
            check(&[265], |leaf| {
                // SAFETY: nullable union words are zero or an aligned
                // record pointer with tag 4. Both descriptors outlive the
                // graph and each store acquires its own strong reference.
                unsafe {
                    let root = imre_record_new(branch);
                    let child = imre_record_new(leaf);
                    let index = imre_dict_new(2, 265);
                    let parent = WeakRecord::new(root);
                    let token = WeakRecord::new(child);
                    replace(root, 0, child as usize | 4, 265);
                    replace(root, 1, index as usize, 5);
                    replace(child, 0, root as usize | 4, 265);
                    assert_eq!(imre_dict_set(index, 1, child as usize | 4), 1);
                    assert_eq!(imre_dict_set(index, 3, root as usize | 4), 1);
                    assert_eq!(imre_dict_set(index, 5, 0), 1);
                    imre_record_release(root);
                    imre_record_release(child);
                    imre_record_collect_cycles(true);
                    assert!(parent.is_live() && token.is_live());
                    // Remove the index's direct link to the parent. It
                    // remains reachable only through the child back edge.
                    assert_eq!(imre_dict_set(index, 3, 0), 1);
                    imre_record_collect_cycles(true);
                    assert!(parent.is_live() && token.is_live());
                    imre_object_release(index);
                    imre_record_collect_cycles(true);
                    assert!(!parent.is_live() && !token.is_live());
                }
            });
        });
    }

    #[test]
    fn automatic_trial_tolerates_partial_storage_and_a_deep_chain() {
        check(&[262, 262], |layout| {
            // SAFETY: a single external root protects the linked records.
            // A second store closes the chain, then releases the last root.
            unsafe {
                let root = imre_record_new(layout);
                let observer = WeakRecord::new(root);
                let mut tail = root;
                for _ in 0..12_000 {
                    let next = imre_record_new(layout);
                    replace(tail, 0, next as usize, 262);
                    imre_record_release(next);
                    tail = next;
                }
                replace(tail, 1, root as usize, 262);
                imre_record_release(root);
                imre_record_collect_cycles(false);
                assert!(!observer.is_live());
            }
        });
    }
}
