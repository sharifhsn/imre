//! Borrowed compiler-emitted member metadata for recursive value representations.
use crate::{Word, usize_of};

use crate::{ObjectOwner, StrOwner};
use std::cell::{Cell, RefCell};
use std::ptr;

use super::{Str, exceptions::string_repr};

// Class name, member name and member value each point to a pooled string root.
type Member = [*const *const Str; 3];
thread_local! { static PLAIN: Cell<*const u8> = const { Cell::new(ptr::null()) }; }
thread_local! { static MEMBERS: Cell<(*const Member, Word)> = const { Cell::new((ptr::null(), 0)) }; }

type ClassRoot = *const *const Str;
thread_local! {
    static CLASSES: Cell<(*const ClassRoot, usize)> = const { Cell::new((ptr::null(), 0)) };
}

/// Register qualified enum class names only for modules that project class values.
///
/// # Safety
/// Each of the `length` entries must point to an initialized string root
/// that lives on this thread until the table is cleared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_enum_class_table(roots: *const ClassRoot, length: usize) {
    CLASSES.set((roots, length));
}

pub(super) fn class_owner(tag: usize) -> StrOwner {
    let (roots, length) = CLASSES.get();
    assert!((1..=length).contains(&tag));
    // SAFETY: the one-based enum tag selects a registered string root.
    unsafe { StrOwner::acquire_word(**roots.add(tag - 1) as usize) }
}

/// EnumType uses the unqualified class name in its own representation.
/// A raw pointer comparison suffices for pooled literals. Also accept an
/// independently interned copy of the same qualified class name.
pub(super) fn is_enum_class(class: &Str) -> bool {
    let (roots, length) = CLASSES.get();
    (0..length).any(|index| {
        // SAFETY: this thread's registration roots each qualified name.
        let candidate = unsafe { &***roots.add(index) };
        ptr::eq(candidate, class) || candidate == class
    })
}

// Bits in the compiler's enum_display_styles table. The low bit selects
// nominal display, the next two describe the payload and the repr method.
const NOMINAL_DISPLAY: u8 = 1;
const OBJECT_VALUE: u8 = 2;
const QUALIFIED_REPR: u8 = 4;
thread_local! {
    static OBJECTS: RefCell<Vec<Option<ObjectOwner>>> = const { RefCell::new(Vec::new()) };
}

fn style(tag: usize) -> u8 {
    assert!((1..=MEMBERS.get().1).contains(&tag));
    // SAFETY: styles and members have the same registered length.
    unsafe { *PLAIN.get().add(tag - 1) }
}

// Optional parallel rows share the canonical tags and lifetime of MEMBERS.
#[repr(C)]
pub struct HttpMember {
    code: Word,
    phrase: *const *const Str,
    description: *const *const Str,
}

thread_local! { static HTTP: Cell<*const HttpMember> = const { Cell::new(ptr::null()) }; }

/// Installs optional HTTP fields for the current enum table.
///
/// # Safety
/// A non-null table must have a row per registered member and live until cleared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_http_enum_table(rows: *const HttpMember) {
    HTTP.set(rows);
}

// None is an ordinary enum; Some(0) is HTTPMethod; HTTPStatus stores its tagged int.
fn http_code(tag: Word) -> Option<Word> {
    let rows = HTTP.get();
    if rows.is_null() {
        return None;
    }
    assert!((1..=MEMBERS.get().1).contains(&tag));
    // SAFETY: the registered parallel table has the same index range as MEMBERS.
    let row = unsafe { &*rows.add(usize_of(tag - 1)) };
    (!row.description.is_null()).then_some(row.code)
}

/// Register the canonical member strings and their Enum or StrEnum display styles.
///
/// # Safety
/// Both tables must contain `length` entries. Their entries and string roots
/// must remain initialized on this thread until the tables are cleared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_enum_display_table(
    members: *const Member,
    length: Word,
    plain: *const u8,
) {
    MEMBERS.set((members, length));
    PLAIN.set(plain);
    // Aliases share their canonical tag. Modules without object-valued
    // members allocate no payload table. Clearing the display roots also
    // releases each module-owned reference.
    let mut objects = Vec::new();
    for tag in 1..=length {
        if style(tag) & OBJECT_VALUE != 0 {
            objects.resize_with(tag, || None);
            objects[tag - 1] = Some(super::inspect::plain());
        }
    }
    OBJECTS.set(objects);
}

/// Return an owned reference to the distinct object of a canonical member.
#[unsafe(no_mangle)]
pub extern "C" fn imre_enum_object(tag: usize) -> *const super::Object {
    OBJECTS.with_borrow(|rows| {
        ObjectOwner::into_raw(ObjectOwner::clone(rows[tag - 1].as_ref().unwrap()))
    })
}

/// object() has identity equality. A fresh object never aliases a member
/// even when the other class declares identically named members.
#[unsafe(no_mangle)]
pub extern "C" fn imre_enum_lookup_object(
    value: *const super::Object,
    first: usize,
    count: usize,
) -> usize {
    let found = OBJECTS.with_borrow(|rows| {
        (first..first + count).find(|&tag| {
            rows[tag - 1]
                .as_ref()
                .is_some_and(|v| ObjectOwner::as_ptr(v) == value)
        })
    });
    if let Some(tag) = found {
        return tag;
    }
    with_member(first, |[class, _, _]| {
        super::exceptions::Error::new(
            super::exceptions::Kind::ValueError,
            format!("<object object at {value:p}> is not a valid {class}"),
        )
        .raise();
    });
    0
}

/// Format a retained member without losing its nominal identity or representation.
pub(super) fn write_display(out: &mut impl std::fmt::Write, tag: Word) -> std::fmt::Result {
    with_member(tag, |[class, name, value]| {
        if style(tag) & NOMINAL_DISPLAY != 0 {
            write!(out, "{class}.{name}")
        } else {
            out.write_str(value.as_str())
        }
    })
}

pub(super) fn class_name(tag: Word) -> String {
    with_member(tag, |[class, _, _]| class.to_string())
}

/// A StrEnum has string indexing and length; an ordinary Enum has neither.
pub(super) fn string_value(tag: Word) -> Option<crate::StrOwner> {
    with_member(tag, |[_, _, value]| {
        let plain = PLAIN.get();
        // SAFETY: with_member proved this index and roots the registered enum value.
        (http_code(tag).unwrap_or(0) == 0 && unsafe { *plain.add(usize_of(tag - 1)) } == 0)
            .then(|| unsafe { crate::StrOwner::acquire_word(std::ptr::from_ref(value) as Word) })
    })
}

fn with_member<R>(tag: Word, f: impl FnOnce([&Str; 3]) -> R) -> R {
    let (members, length) = MEMBERS.get();
    assert!((1..=length).contains(&tag), "invalid string enum tag");
    // SAFETY: the registered table and its three initialized string roots remain
    // alive through this nonreentrant call. The one-based index was checked above.
    f(unsafe { (*members.add(usize_of(tag - 1))).map(|root| &**root) })
}

/// Selects the canonical member of an ordinary string-valued Enum by value.
///
/// # Safety
/// The caller roots the text and supplies a nonempty range in the installed member table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_enum_lookup(text: *const Str, first: Word, count: Word) -> Word {
    // SAFETY: the caller roots the immutable lookup value.
    let text = unsafe { &*text };
    for tag in first..first + count {
        if style(tag) & OBJECT_VALUE == 0
            && http_code(tag).unwrap_or(0) == 0
            && with_member(tag, |[_, _, value]| value == text)
        {
            return tag;
        }
    }
    with_member(first, |[class, _, _]| {
        super::exceptions::Error::new(
            super::exceptions::Kind::ValueError,
            format!("{} is not a valid {class}", string_repr(text)),
        )
        .raise();
    });
    0
}

/// Return a class's canonical tag for a Python integer, or zero for a missing dictionary key.
/// Status codes are immediate Python integers, so a heap integer cannot compare equal.
#[unsafe(no_mangle)]
pub extern "C" fn imre_enum_find_int(word: Word, first: Word, count: Word) -> Word {
    (first..first + count)
        .find(|&tag| http_code(tag) == Some(word))
        .unwrap_or(0)
}

/// Looks up a rooted Python integer without equating its decimal text to a string.
///
/// # Safety
/// The caller roots the canonical integer and supplies the class's member range.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_enum_lookup_int(word: Word, first: Word, count: Word) -> Word {
    let tag = imre_enum_find_int(word, first, count);
    if tag != 0 {
        return tag;
    }
    // SAFETY: the caller roots word, and int_str returns one owned string reference.
    let text = unsafe { StrOwner::from_raw(crate::imre_int_str(word)) };
    with_member(first, |[class, _, _]| {
        super::exceptions::Error::new(
            super::exceptions::Kind::ValueError,
            format!("{text} is not a valid {class}"),
        )
        .raise();
    });
    0
}

/// Return an owned view of the canonical name, including for aliases.
/// Validate the member against this thread's live table before projection.
///
/// # Safety
/// The caller keeps the erased value and the corresponding table rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_enum_name(value: *const super::Object) -> *const Str {
    // SAFETY: the caller keeps the boxed owner alive through inspection.
    let tag = unsafe { super::boxed_values::imre_object_enum_tag(value) };
    if !(1..=MEMBERS.get().1).contains(&tag) {
        return super::exceptions::Error::return_static_message(
            super::exceptions::Kind::AttributeError,
            "expected an enum member",
            ptr::null(),
        );
    }
    with_member(tag, |[_, name, _]| {
        // SAFETY: the member table roots this string while we take a new owner.
        StrOwner::into_raw(unsafe { StrOwner::acquire_word(ptr::from_ref(name) as usize) })
    })
}

/// Formats an ordinary Enum using its canonical member name.
#[unsafe(no_mangle)]
pub extern "C" fn imre_enum_string(tag: Word) -> *const Str {
    with_member(tag, |[class, name, _]| {
        StrOwner::into_raw(StrOwner::new(Str::new(format!("{class}.{name}"))))
    })
}

pub(super) fn compare(left: Word, right: Word) -> std::cmp::Ordering {
    // The integer column holds tagged nonnegative immediate words,
    // including 1 for zero. Word zero marks a string-valued HTTP method.
    if let (Some(a), Some(b)) = (http_code(left), http_code(right))
        && a != 0
        && b != 0
    {
        return a.cmp(&b);
    }
    with_member(left, |a| with_member(right, |b| a[2].cmp(b[2])))
}

pub(super) fn write_repr(
    output: &mut super::values::ReprWriter<'_>,
    tag: Word,
) -> std::fmt::Result {
    use std::fmt::Write as _;
    with_member(tag, |[class, name, value]| {
        let style = style(tag);
        if style & QUALIFIED_REPR != 0 {
            return write!(output, "{class}.{name}");
        }
        output.write_char('<')?;
        output.write_str(class)?;
        output.write_char('.')?;
        output.write_str(name)?;
        match http_code(tag) {
            Some(0) => {}
            Some(_) => {
                output.write_str(": ")?;
                output.write_str(value)?;
            }
            None if style & OBJECT_VALUE != 0 => {
                OBJECTS.with_borrow(|rows| {
                    let owner = ObjectOwner::as_ptr(rows[tag - 1].as_ref().unwrap());
                    write!(output, ": <object object at {owner:p}>")
                })?;
            }
            None => {
                output.write_str(": ")?;
                super::exceptions::write_quoted_repr(value, output)?;
            }
        }
        output.write_char('>')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::values::imre_value_repr;
    use crate::objects::words::{NULLABLE, WordKind};

    #[test]
    fn integer_members_sort_numerically_and_repr_does_not_change_str() {
        let texts = ["Stage", "TEN", "10", "TWO", "2"].map(|s| StrOwner::new(Str::new(s)));
        let roots = texts.each_ref().map(StrOwner::as_ptr);
        let members = [
            [&roots[0], &roots[1], &roots[2]],
            [&roots[0], &roots[3], &roots[4]],
        ]
        .map(|fields| fields.map(std::ptr::from_ref));
        let styles = [QUALIFIED_REPR, 0];
        let rows = [10, 2].map(|value| HttpMember {
            code: value * 2 + 1,
            phrase: &roots[0],
            description: &roots[0],
        });
        // SAFETY: the parallel rows, styles and string roots live until teardown.
        unsafe {
            imre_enum_display_table(members.as_ptr(), members.len(), styles.as_ptr());
            imre_http_enum_table(rows.as_ptr());
            let mut shown = String::new();
            write_display(&mut shown, 1).unwrap();
            let repr = StrOwner::from_raw(imre_value_repr(1, 10));
            let ordinary = StrOwner::from_raw(imre_value_repr(2, 10));
            let order = compare(1, 2);
            imre_http_enum_table(ptr::null());
            imre_enum_display_table(ptr::null(), 0, ptr::null());
            assert_eq!(shown, "10");
            assert_eq!(*repr, "Stage.TEN");
            assert_eq!(*ordinary, "<Stage.TWO: 2>");
            assert!(order.is_gt());
        }
    }

    #[test]
    fn erased_member_name_outlives_its_view_and_table() {
        let texts = ["Stage", "BEGIN", "start"].map(|s| StrOwner::new(Str::new(s)));
        let roots = texts.each_ref().map(StrOwner::as_ptr);
        let member = roots.each_ref().map(ptr::from_ref);
        let style = 0;
        // SAFETY: the one-based tag addresses the only registered row.
        // All three initialized roots and the style outlive the registration.
        let name = unsafe {
            imre_enum_display_table(&member, 1, &style);
            let view = ObjectOwner::from_raw(crate::objects::boxed_values::imre_box_value(10, 1));
            let name = StrOwner::from_raw(imre_object_enum_name(ObjectOwner::as_ptr(&view)));
            drop(view);
            imre_enum_display_table(ptr::null(), 0, ptr::null());
            name
        };
        assert!(StrOwner::ptr_eq(&name, &texts[1]));
        assert_eq!(StrOwner::strong_count(&texts[1]), 2);
        drop(texts);
        assert_eq!(*name, "BEGIN");
        assert_eq!(StrOwner::strong_count(&name), 1);
    }

    #[test]
    fn scalar_tags_own_no_roots_and_render_the_canonical_member() {
        let texts = ["Status", "FIRST", "z\n", "LAST", "a"].map(|s| StrOwner::new(Str::new(s)));
        let roots = texts.each_ref().map(StrOwner::as_ptr);
        let members = [
            [&roots[0], &roots[1], &roots[2]],
            [&roots[0], &roots[3], &roots[4]],
        ]
        .map(|fields| fields.map(std::ptr::from_ref));
        let styles = [0; 2];
        // SAFETY: both tables and their string roots live until explicit teardown.
        unsafe {
            imre_enum_display_table(members.as_ptr(), members.len(), styles.as_ptr());
            let kind = WordKind::new(10);
            drop(kind.acquire(1));
            assert!(texts.iter().all(|s| StrOwner::strong_count(s) == 1));
            assert!(compare(1, 2).is_gt());
            assert_eq!(
                *StrOwner::from_raw(imre_value_repr(1, 10)),
                "<Status.FIRST: 'z\\n'>"
            );
            assert_eq!(
                *StrOwner::from_raw(imre_value_repr(2, 10 | NULLABLE)),
                "<Status.LAST: 'a'>"
            );
            assert_eq!(
                *StrOwner::from_raw(imre_value_repr(0, 10 | NULLABLE)),
                "None"
            );
            imre_enum_display_table(ptr::null(), 0, ptr::null());
        }
    }
}
