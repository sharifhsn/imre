//! A field is borrowed only until its owner can be released or edited.
//! Project by checked ordinal or by name through the same schema. Large
//! integers export their low word eagerly and their limbs only on demand.
use super::{Bytes, File, Value};
use imre_ast::python_ast::{Attribute, Literal, Tag};

#[repr(C)]
pub struct Field {
    pub tag: Tag,
    pub slot: u32,
    pub bits: u64,
    pub span: Bytes,
}

impl Field {
    fn scalar(tag: Tag, bits: u64) -> Self {
        Self {
            tag,
            slot: 0,
            bits,
            span: "".into(),
        }
    }
    fn span(tag: Tag, bytes: &[u8]) -> Self {
        Self {
            span: Bytes {
                data: bytes.as_ptr(),
                len: bytes.len(),
            },
            ..Self::scalar(tag, 0)
        }
    }
    fn project(slot: u32, value: Option<Value<'_>>) -> Self {
        let scalar = Self::scalar;
        let mut field = match value {
            None | Some(Value::Names(..)) => scalar(Tag::Missing, 0),
            Some(Value::None) => scalar(Tag::None, 0),
            Some(Value::Node(n)) => scalar(Tag::Node, u64::from(n.id().get())),
            Some(Value::List(s)) => scalar(Tag::List, s.len() as u64),
            Some(Value::Text(t)) => Self::span(Tag::Text, t.as_bytes()),
            Some(Value::Integer(i)) => scalar(Tag::Integer, i as u64),
            Some(Value::Literal(l)) => match l {
                Literal::None => scalar(Tag::None, 0),
                Literal::Ellipsis => scalar(Tag::Ellipsis, 0),
                Literal::Boolean(x) => scalar(Tag::Bool, u64::from(*x)),
                Literal::Float(x) => scalar(Tag::Float, x.to_bits()),
                Literal::Imaginary(x) => scalar(Tag::Imaginary, x.to_bits()),
                Literal::Text(x) => Self::span(Tag::Text, x.as_bytes()),
                Literal::Bytes(x) => Self::span(Tag::Bytes, x),
                Literal::Integer(x) if *x <= i64::MAX as u64 => scalar(Tag::Integer, *x),
                Literal::Integer(x) => Self::wide(*x, 1),
                Literal::BigInteger(n) => {
                    let mut words = n.iter_u64_digits();
                    let count = words.len();
                    let low = words.next().unwrap_or(0);
                    let bits = if **n < Default::default() {
                        low.wrapping_neg()
                    } else {
                        low
                    };
                    Self::wide(bits, count)
                }
            },
        };
        field.slot = slot;
        field
    }
    fn wide(bits: u64, count: usize) -> Self {
        Self {
            span: Bytes {
                data: std::ptr::null(),
                len: count,
            },
            ..Self::scalar(Tag::Wide, bits)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_syntax_v1_field(file: &File, id: u32, slot: u32, index: i64) -> Field {
    let value = if index == -1 {
        file.field(id, slot)
    } else {
        usize::try_from(index)
            .ok()
            .and_then(|i| file.sequence(id, slot)?.get(i))
    };
    Field::project(slot, value)
}

/// # Safety
/// The caller keeps the name bytes readable through this call and
/// copies returned text before the next mutation or release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_syntax_v1_find(file: &File, id: u32, name: Bytes) -> Field {
    // SAFETY: The host lends this UTF-8 span for the lookup.
    let key = unsafe { name.read() };
    let Some((attr, value)) = key.and_then(|k| file.node(id)?.lookup(k)) else {
        return Field::scalar(Tag::Missing, 0);
    };
    let slot = match attr {
        Attribute::Field(n) => n as u32,
        Attribute::Location(_) => u32::MAX,
        Attribute::Metadata(_) => return Field::scalar(Tag::Missing, 0),
    };
    Field::project(slot, Some(value))
}

/// # Safety
/// The caller provides exclusive, aligned, writable storage for count
/// u64 limbs. The count must be the one observed for this field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_syntax_v1_limbs(
    file: &File,
    id: u32,
    slot: u32,
    dst: *mut u64,
    count: usize,
) -> i32 {
    if dst.is_null() || count == 0 || count > isize::MAX as usize / 8 {
        return 0;
    }
    match file.field(id, slot) {
        Some(Value::Literal(Literal::Integer(x))) if count == 1 => {
            // SAFETY: At least one writable limb by the entry contract.
            unsafe { dst.write(*x) };
            1
        }
        Some(Value::Literal(Literal::BigInteger(x))) => {
            let words = x.iter_u64_digits();
            if words.len() != count {
                return 0;
            }
            for (i, w) in words.enumerate() {
                // SAFETY: The exact length of the limb iterator was checked.
                unsafe { dst.add(i).write(w) };
            }
            if **x < Default::default() { -1 } else { 1 }
        }
        _ => 0,
    }
}

/// # Safety
/// All byte spans are readable for this call, external to the file, and
/// the caller holds no borrows into the file across a write. Stable row IDs
/// and previously copied text can survive replacement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_syntax_v1_edit(
    file: &mut File,
    id: u32,
    key: Bytes,
    tag: u32,
    number: i64,
    text: Bytes,
) -> i32 {
    use imre_ast::python_ast::{Edit, EditError};
    let Some(row) = file.node(id).map(|node| node.id()) else {
        return 0;
    };
    // SAFETY: Both spans are supplied by the host and readable until return.
    let Some(name) = (unsafe { key.read() }) else {
        return -1;
    };
    let edit = match tag {
        t if t == Tag::Missing as u32 => Edit::Delete,
        t if t == Tag::None as u32 => Edit::None,
        t if t == Tag::Text as u32 => {
            // SAFETY: Copy the host string before updating the owner's overlay.
            let Some(s) = (unsafe { text.read() }) else {
                return -1;
            };
            Edit::Text(s.into())
        }
        t if t == Tag::Integer as u32 => Edit::Integer(number),
        _ => return -1,
    };
    let Ok(arena) = &mut file.0 else {
        return 0;
    };
    match arena.edit(row, name, edit) {
        Ok(()) => 1,
        Err(EditError::Missing) => 0,
        Err(EditError::Incompatible) => -1,
        Err(EditError::Capacity) => -2,
    }
}
