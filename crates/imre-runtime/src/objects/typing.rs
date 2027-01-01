//! Preserve original source functions by module, qualified name and first source line.
use super::records::{self, RecordDescriptor};
use super::words::{OwnedWord, WordKind, Words};
use super::{Int, Object, Str};
use crate::StrOwner;
use crate::Word;
use std::cell::RefCell;
use std::collections::HashMap;

// The first four words own module, qualname, name and an optional deprecation
// marker, followed by two private scalars, an optional docstring and
// the optional dictionary of checked list attributes.
const LINE: usize = 4;
const FLAGS: usize = 5;
const SHARED: usize = 1;
const PROVIDER: usize = 2;
const DOC: usize = 6;
const LISTS: usize = 7;
struct AttributeLayout(RecordDescriptor);
// SAFETY: the descriptor and its kind array are immutable and static.
unsafe impl Sync for AttributeLayout {}
static KINDS: [u32; 8] = [3, 3, 3, 3, 0, 0, 3, 5];
static ATTRIBUTES: AttributeLayout = AttributeLayout(RecordDescriptor {
    length: KINDS.len() as Word,
    kinds: KINDS.as_ptr(),
    semantics: std::ptr::null(),
});

// Only private rows with list storage need a collector entry. Sharing
// the initial row, or writing a string attribute, does not create one.
// Separate statics have distinct addresses and identical field layouts.
static LIST_ATTRIBUTES: AttributeLayout = AttributeLayout(RecordDescriptor {
    length: KINDS.len(),
    kinds: KINDS.as_ptr(),
    semantics: std::ptr::null(),
});

pub(super) fn owned_list_slot(layout: &RecordDescriptor) -> Option<usize> {
    std::ptr::eq(layout, &LIST_ATTRIBUTES.0).then_some(LISTS)
}

type Groups = HashMap<String, HashMap<String, Vec<(usize, OwnedWord)>>>;
const OVERLOAD_DUMMY_ERROR: &str = "You should not call an overloaded function. A series of @overload-decorated functions outside a stub module should always be followed by an implementation that is not @overload-ed.";

/// Re-executing a source site replaces its function without reordering other overloads.
fn register_overload(group: &mut Vec<(usize, OwnedWord)>, line: usize, function: OwnedWord) {
    if let Some((_, previous)) = group.iter_mut().find(|(existing, _)| *existing == line) {
        *previous = function;
    } else {
        group.push((line, function));
    }
}
thread_local! {
    // A program-local ordinal can be reused by independently compiled modules.
    // These defaults contain strings and scalars only, never function owners.
    static SITES: RefCell<HashMap<u32, OwnedWord>> = RefCell::default();
    static REGISTRY: RefCell<Groups> = RefCell::default();
    static DUMMY: crate::ObjectOwner = {
        // SAFETY: this constructor transfers one strong reference.
        unsafe { crate::ObjectOwner::from_raw(super::inspect::imre_plain_object_new()) }
    };
}

/// Unbound functions store the attribute row in their unused context.
/// A reflected closure instead owns its captures, public link and metadata
/// independently. Only these layouts may be given to the reflection API.
unsafe fn attribute_slot(function: *const Word) -> *mut *mut Word {
    // SAFETY: generated callers prove a source function layout with a
    // metadata slot. The four-word layout is reserved for closures here.
    unsafe {
        let index = if records::descriptor(function).length == 4 {
            3
        } else {
            1
        };
        function.add(index).cast::<*mut Word>().cast_mut()
    }
}

unsafe fn fields(function: *const Word) -> *mut Word {
    // SAFETY: the caller roots a function with initialized metadata.
    let attributes = unsafe { attribute_slot(function).read() };
    assert!(!attributes.is_null(), "missing source function metadata");
    attributes
}

/// Attaches a shared default record to the fresh function. The first mutation
/// copies this record, so separately executed definitions retain distinct state.
///
/// # Safety
/// The callable owns an empty metadata slot. Its module, qualname and short name are
/// rooted native strings. The optional docstring is null or rooted.
/// The provider flag certifies a checked, synchronous entry with no
/// explicit arguments and a boxed object result, including default views.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_declare_function(
    function: *mut Word,
    id: u32,
    module: *const Str,
    qualname: *const Str,
    name: *const Str,
    line: u32,
    doc: *const Str,
    provider: bool,
) {
    let flags = SHARED | if provider { PROVIDER } else { 0 };
    SITES.with_borrow_mut(|sites| {
        let names = [module, qualname, name];
        let initial = || {
            // SAFETY: the descriptor is static. The fresh record owns each
            // retained string and the absent marker remains zero initialized.
            unsafe {
                let attrs = records::imre_record_new(&ATTRIBUTES.0);
                for (i, value) in names.into_iter().enumerate() {
                    StrOwner::increment_strong_count(value);
                    attrs.add(i).cast::<*const Str>().write(value);
                }
                attrs.add(LINE).write(line as Word);
                attrs.add(FLAGS).write(flags);
                if !doc.is_null() {
                    StrOwner::increment_strong_count(doc);
                    attrs.add(DOC).cast::<*const Str>().write(doc);
                }
                OwnedWord::from_owned(attrs as Word, WordKind::new(6))
            }
        };
        let site = sites
            .entry(id)
            .and_modify(|site| {
                let attrs = site.word as *const Word;
                // SAFETY: the cached row owns these three strings and keeps its
                // initial fields immutable. Each function holds its own row reference.
                if unsafe {
                    *attrs.cast::<[*const Str; 3]>() != names
                        || *attrs.add(LINE) != line as Word
                        || *attrs.add(FLAGS) != flags
                        || attrs.add(DOC).cast::<*const Str>().read() != doc
                } {
                    *site = initial();
                }
            })
            .or_insert_with(initial);
        // SAFETY: transfer the new owner into the empty callable context.
        unsafe {
            site.clone()
                .initialize_record_field(attribute_slot(function).cast());
        }
    });
}

/// A function tag alone does not establish arity or a result ABI.
///
/// # Safety
/// The caller roots a boxed value. A function word always owns a
/// metadata-bearing plain function. A non-null result is borrowed.
pub(super) unsafe fn provider_payload(value: *const Object) -> *const Word {
    // SAFETY: inspect the immutable ABI flag only on a plain function.
    unsafe {
        let Some((kind, word)) = (*value).0.with(super::exceptions::projected_word) else {
            return std::ptr::null();
        };
        if kind.raw() == 14 && *fields(word as *const Word).add(FLAGS) & PROVIDER != 0 {
            word as *const Word
        } else {
            std::ptr::null()
        }
    }
}

/// # Safety
/// The caller roots the view throughout projection. Success transfers
/// a separate strong reference. Never call an unchecked code pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_provider(value: *const Object) -> *const Word {
    // SAFETY: provider_payload borrows only from the rooted object and
    // its function record remains live until the acquire completes.
    unsafe {
        let function = provider_payload(value);
        if function.is_null() {
            return super::exceptions::Error::new(
                super::exceptions::Kind::TypeError,
                "erased function does not have a checked nullary entry",
            )
            .returning(std::ptr::null());
        }
        records::imre_record_retain(function);
        function
    }
}

unsafe fn with_key<R>(function: *const Word, f: impl FnOnce(&str, &str, usize) -> R) -> R {
    // SAFETY: the live source function roots both required strings across f.
    unsafe {
        let attrs = fields(function);
        let get = |index: usize| (&*attrs.add(index).cast::<*const Str>().read()).as_str();
        f(get(0), get(1), crate::usize_of(*attrs.add(LINE)))
    }
}

/// # Safety
/// The source function and its attributes stay rooted until the registry takes
/// its own reference. Replacing a source line preserves its insertion position.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_overload(function: *const Word) {
    // SAFETY: the caller holds the function throughout registration.
    unsafe {
        with_key(function, |module, name, line| {
            REGISTRY.with_borrow_mut(|registry| {
                let group = registry
                    .entry(module.into())
                    .or_default()
                    .entry(name.into())
                    .or_default();
                let owner = WordKind::new(14).acquire(function as Word);
                register_overload(group, line, owner);
            })
        });
    }
}

/// CPython creates a name bucket before discovering that a builtin lacks __code__.
///
/// # Safety
/// Both strings are rooted native literals describing a proven builtin.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_overload_builtin(module: *const Str, name: *const Str) {
    // SAFETY: both immutable strings remain live during the lookup.
    let (module, name) = unsafe { ((&*module).as_str(), (&*name).as_str()) };
    REGISTRY.with_borrow_mut(|registry| {
        registry
            .entry(module.into())
            .or_default()
            .entry(name.into())
            .or_default();
    });
}

fn snapshot(module: &str, name: &str) -> *const Object {
    REGISTRY.with_borrow(|registry| {
        let mut words = Words::new(14);
        if let Some(group) = registry.get(module).and_then(|names| names.get(name)) {
            words
                .values
                .extend(group.iter().map(|(_, owner)| owner.clone().into_word()));
        }
        crate::ObjectOwner::into_raw(words.into_object())
    })
}

/// # Safety
/// The source function and its current attributes remain live during lookup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_get_overloads(function: *const Word) -> *const Object {
    // SAFETY: the caller holds the function until the fresh result owns all elements.
    unsafe { with_key(function, |module, name, _| snapshot(module, name)) }
}

/// # Safety
/// The two arguments are rooted strings naming a builtin without a code object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_get_builtin_overloads(
    module: *const Str,
    name: *const Str,
) -> *const Object {
    // SAFETY: both literals remain rooted during lookup.
    unsafe { snapshot((&*module).as_str(), (&*name).as_str()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_typing_clear_overloads() {
    drop(REGISTRY.with_borrow_mut(std::mem::take));
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_typing_registry_len() -> Word {
    REGISTRY.with_borrow(|registry| Int::from_usize(registry.len()).into_raw())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_typing_overload_dummy() -> *const Object {
    crate::ObjectOwner::into_raw(DUMMY.with(crate::ObjectOwner::clone))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_typing_call_stub() -> u8 {
    super::exceptions::Error::new(
        super::exceptions::Kind::NotImplementedError,
        OVERLOAD_DUMMY_ERROR,
    )
    .raise();
    0
}

pub(super) unsafe fn write_repr(
    out: &mut super::values::ReprWriter<'_>,
    function: Word,
) -> std::fmt::Result {
    use std::fmt::Write;
    // SAFETY: the enclosing container roots the admitted source function.
    unsafe {
        with_key(function as *const Word, |_, name, _| {
            write!(out, "<function {name} at {function:#x}>")
        })
    }
}

/// # Safety
/// The rooted source function owns its attribute record. A nonzero
/// result transfers one string reference in the Optional[str] ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_function_doc(function: *const usize) -> usize {
    // SAFETY: the row is live and this slot is always null or an owned string.
    unsafe {
        let doc = fields(function).add(DOC).cast::<*const Str>().read();
        if !doc.is_null() {
            StrOwner::increment_strong_count(doc);
        }
        doc as usize
    }
}

/// # Safety
/// The source function owns its attributes; index 0..4 selects a text field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_function_attr(
    function: *const Word,
    index: u32,
) -> *const Str {
    assert!(index < 4);
    // SAFETY: the function roots its attribute record and strings.
    let value = unsafe { *fields(function).add(index as usize).cast::<*const Str>() };
    if value.is_null() {
        super::exceptions::Error::new(
            super::exceptions::Kind::AttributeError,
            "'function' object has no attribute '__deprecated__'",
        )
        .raise();
    } else {
        // SAFETY: transfer one additional retained reference to the caller.
        unsafe {
            StrOwner::increment_strong_count(value);
        }
    }
    value
}

/// # Safety
/// The function owns a live attribute record. On the first write its
/// immutable, shared defaults must be copied into a private row.
unsafe fn writable_fields(function: *mut usize, lists: bool) -> *mut usize {
    // SAFETY: the source owns this metadata slot. The shared
    // row contains only scalar fields, strings and a null dictionary.
    unsafe {
        let context = attribute_slot(function);
        let attrs = fields(function);
        let current = records::descriptor(attrs);
        if *attrs.add(FLAGS) & SHARED == 0 && (!lists || owned_list_slot(current).is_some()) {
            return attrs;
        }
        // A previous mutation may already have made this row private.
        // Preserve its attributes when upgrading to a tracked descriptor.
        let layout = if lists {
            &LIST_ATTRIBUTES.0
        } else {
            &ATTRIBUTES.0
        };
        let copy = records::shallow_copy_as(attrs, layout);
        if copy.is_null() {
            return std::ptr::null_mut();
        }
        *copy.add(FLAGS) &= !SHARED;
        *context = copy;
        records::imre_record_release(attrs);
        copy
    }
}

/// # Safety
/// The caller roots the source function while borrowing its private
/// attribute dictionary. A null pointer denotes a never-written row.
unsafe fn attached(function: *const usize) -> *const Object {
    // SAFETY: this is the final nullable Object field of the metadata.
    unsafe { fields(function).add(LISTS).cast::<*const Object>().read() }
}

/// # Safety
/// The name is rooted by the lookup or deletion.
unsafe fn absent_attribute(name: *const Str) {
    if super::exceptions::imre_error_pending() == 0 {
        // SAFETY: only the owned error message escapes this scope.
        let name = unsafe { (&*name).as_str() };
        super::exceptions::Error::new(
            super::exceptions::Kind::AttributeError,
            compact_str::format_compact!("'function' object has no attribute '{name}'"),
        )
        .raise();
    }
}

/// # Safety
/// The caller roots a source function and a native attribute name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_list_has(function: *const usize, name: *const Str) -> bool {
    // SAFETY: the function owns the table and its keys are exact strings.
    unsafe {
        let table = attached(function);
        !table.is_null() && super::mappings::imre_dict_contains(table, name as usize) != 0
    }
}

/// # Safety
/// Both arguments are rooted. The name has one checked concrete list
/// layout across all writes. A hit transfers a strong reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_list_get(
    function: *const usize,
    name: *const Str,
) -> *const Object {
    // SAFETY: the attribute dictionary stores non-null list objects
    // and the output word is independent of its backing storage.
    unsafe {
        let table = attached(function);
        let mut word = 0;
        if table.is_null()
            || super::mappings::imre_dict_try_get(table, name as usize, &mut word) == 0
        {
            absent_attribute(name);
            return std::ptr::null();
        }
        word as *const Object
    }
}

/// # Safety
/// Inputs are rooted. The function owns its private row and installed
/// table. Each list element must obey its concrete ownership descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_list_set(
    value: *const Object,
    function: *mut usize,
    name: *const Str,
) -> u8 {
    // SAFETY: the shared defaults never hold a list. A private row
    // receives the new dictionary's owner and set retains its inputs.
    unsafe {
        let attrs = writable_fields(function, true);
        if attrs.is_null() {
            return 0;
        }
        let slot = attrs.add(LISTS).cast::<*const Object>();
        let mut table = slot.read();
        if table.is_null() {
            table = super::mappings::imre_dict_new(WordKind::STR.raw(), WordKind::OBJECT.raw());
            slot.write(table);
        }
        super::mappings::imre_dict_set(table, name as usize, value as usize);
    }
    0
}

/// # Safety
/// The caller roots the source function and the string key. Any
/// independently held alias of the removed list remains an owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_list_delete(function: *const usize, name: *const Str) -> u8 {
    // SAFETY: a hit implies an unshared row. No Python code runs
    // between the string membership check and the deletion.
    unsafe {
        if imre_typing_list_has(function, name) {
            super::mappings::imre_dict_delete(attached(function), name as usize);
        } else {
            absent_attribute(name);
        }
    }
    0
}

/// # Safety
/// The caller roots both the string and the plain mutable function; the index
/// selects one of its four owned string fields.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_typing_set_function_attr(
    value: *const Str,
    function: *mut Word,
    index: u32,
) -> u8 {
    assert!(index < 4);
    // SAFETY: copy the defaults before replacing a retained string.
    unsafe {
        let attrs = writable_fields(function, false);
        if attrs.is_null() {
            return 0;
        }
        StrOwner::increment_strong_count(value);
        let previous = attrs
            .add(index as usize)
            .cast::<*const Str>()
            .replace(value);
        if !previous.is_null() {
            StrOwner::decrement_strong_count(previous);
        }
    }
    0
}

/// Copy observable function attributes without changing the adapter target,
/// capture, provider bit or source location. The caller installs __wrapped__
/// last. The source dictionary is merged into a different mapping, so list
/// values stay shared while reassignment and deletion stay independent.
///
/// # Safety
/// Both arguments are rooted source functions with initialized metadata.
/// The destination is writable and no borrowed attribute spans this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_function_copy_metadata(
    wrapper: *mut Word,
    wrapped: *const Word,
    assigned: bool,
    updated: bool,
) {
    if std::ptr::eq(wrapper, wrapped) {
        return;
    }
    // SAFETY: the rooted source keeps every string and dictionary alive.
    // Copy on write makes the destination row private before any updates.
    unsafe {
        let source = fields(wrapped);
        let lists = if updated {
            attached(wrapped)
        } else {
            std::ptr::null()
        };
        let target = writable_fields(wrapper, !lists.is_null());
        if target.is_null() {
            return;
        }
        for index in [0, 1, 2, DOC, 3] {
            let value = source.add(index).cast::<*const Str>().read();
            // __deprecated__ lives in the function dictionary. An absent
            // key on the source leaves the destination's own key in place.
            if if index == 3 {
                !updated || value.is_null()
            } else {
                !assigned
            } {
                continue;
            }
            if !value.is_null() {
                StrOwner::increment_strong_count(value);
            }
            let old = target.add(index).cast::<*const Str>().replace(value);
            if !old.is_null() {
                StrOwner::decrement_strong_count(old);
            }
        }
        if !lists.is_null() {
            let slot = target.add(LISTS).cast::<*const Object>();
            let mut table = slot.read();
            if table.is_null() {
                table = super::mappings::imre_dict_new(WordKind::STR.raw(), WordKind::OBJECT.raw());
                slot.write(table);
            }
            super::mappings::imre_dict_update(table, lists);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ObjectOwner;
    use crate::objects::{boxed_values, exceptions, imre_seq_new, unions};

    const CALLABLE: &RecordDescriptor = &RecordDescriptor {
        length: 2,
        kinds: [0, 6].as_ptr(),
        semantics: std::ptr::null(),
    };

    #[test]
    fn shared_site_detaches_on_write_and_list_alias_outlives_deletion() {
        let text = StrOwner::new(Str::new("marked"));
        let name = StrOwner::as_ptr(&text);
        // SAFETY: CALLABLE has the unbound two-word layout. No entry is
        // invoked. Both names and the docstring are rooted for each use.
        unsafe {
            let a = records::imre_record_new(CALLABLE);
            let b = records::imre_record_new(CALLABLE);
            for function in [a, b] {
                imre_typing_declare_function(function, 5, name, name, name, 3, name, true);
            }
            assert_eq!(fields(a), fields(b));
            let list = ObjectOwner::from_raw(imre_seq_new(3));
            let weak = ObjectOwner::downgrade(&list);
            imre_typing_list_set(ObjectOwner::as_ptr(&list), a, name);
            assert_ne!(fields(a), fields(b));
            assert!(imre_typing_list_has(a, name));
            assert!(!imre_typing_list_has(b, name));
            let alias = ObjectOwner::from_raw(imre_typing_list_get(a, name));
            assert_eq!(ObjectOwner::as_ptr(&alias), ObjectOwner::as_ptr(&list));
            drop(list);
            imre_typing_list_delete(a, name);
            assert!(!imre_typing_list_has(a, name));
            assert_eq!(*fields(a).add(FLAGS), PROVIDER);
            let doc = StrOwner::from_raw(imre_typing_function_doc(a) as *const Str);
            assert_eq!(StrOwner::as_ptr(&doc), name);
            records::imre_record_release(a);
            records::imre_record_release(b);
            assert!(weak.upgrade().is_some());
            drop(alias);
            assert!(weak.upgrade().is_none());
            assert_eq!(exceptions::imre_error_pending(), 0);
        }
    }

    #[test]
    fn provider_projection_checks_the_abi_and_retains_the_original() {
        let text = StrOwner::new(Str::new("select"));
        let name = StrOwner::as_ptr(&text);
        // SAFETY: both records have the static unbound layout. A reused
        // ordinal must not grant the newer function the older entry ABI.
        unsafe {
            let a = records::imre_record_new(CALLABLE);
            let b = records::imre_record_new(CALLABLE);
            imre_typing_declare_function(a, 7, name, name, name, 1, std::ptr::null(), true);
            imre_typing_declare_function(b, 7, name, name, name, 1, std::ptr::null(), false);
            let valid = boxed_values::imre_box_value(14, a as usize);
            let invalid = ObjectOwner::from_raw(boxed_values::imre_box_value(14, b as usize));
            records::imre_record_release(a);
            records::imre_record_release(b);
            assert_eq!(provider_payload(valid), a as *const usize);
            assert!(imre_object_provider(ObjectOwner::as_ptr(&invalid)).is_null());
            assert!(exceptions::take_pending().is_some());
            let retained = imre_object_provider(valid);
            let tagged = unions::imre_union_from_object(valid as usize);
            assert_eq!(tagged, retained as usize | 4);
            unions::imre_union_release(tagged);
            let read = StrOwner::from_raw(imre_typing_function_attr(retained, 2));
            assert_eq!(StrOwner::as_ptr(&read), name);
            records::imre_record_release(retained);
            assert_eq!(exceptions::imre_error_pending(), 0);
        }
    }
}
