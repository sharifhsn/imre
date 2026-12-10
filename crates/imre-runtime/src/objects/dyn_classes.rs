// Class ids of values that are not instances of a compiled class. The runtime and the
// compiler both `include!` this file, so the two lists cannot drift apart.
//
// Compiled classes are numbered densely from 1 (0 marks a record that is not a class
// instance), so this reserved block sits at the top of the id space and never meets them.

pub(crate) const BUILTIN_CLASS_BASE: u32 = 0x7FFF_FF00;
/// A native value with no more specific builtin class below.
pub(crate) const CLASS_OBJECT: u32 = BUILTIN_CLASS_BASE;
pub(crate) const CLASS_NONE: u32 = BUILTIN_CLASS_BASE + 1;
pub(crate) const CLASS_BOOL: u32 = BUILTIN_CLASS_BASE + 2;
pub(crate) const CLASS_INT: u32 = BUILTIN_CLASS_BASE + 3;
pub(crate) const CLASS_FLOAT: u32 = BUILTIN_CLASS_BASE + 4;
pub(crate) const CLASS_STR: u32 = BUILTIN_CLASS_BASE + 5;
pub(crate) const CLASS_BYTES: u32 = BUILTIN_CLASS_BASE + 6;
pub(crate) const CLASS_LIST: u32 = BUILTIN_CLASS_BASE + 7;
pub(crate) const CLASS_TUPLE: u32 = BUILTIN_CLASS_BASE + 8;
pub(crate) const CLASS_DICT: u32 = BUILTIN_CLASS_BASE + 9;
pub(crate) const CLASS_SET: u32 = BUILTIN_CLASS_BASE + 10;
pub(crate) const CLASS_FROZENSET: u32 = BUILTIN_CLASS_BASE + 11;
pub(crate) const CLASS_TYPE: u32 = BUILTIN_CLASS_BASE + 12;
pub(crate) const CLASS_FUNCTION: u32 = BUILTIN_CLASS_BASE + 13;
pub(crate) const CLASS_NOT_IMPLEMENTED: u32 = BUILTIN_CLASS_BASE + 14;
pub(crate) const CLASS_ELLIPSIS: u32 = BUILTIN_CLASS_BASE + 15;
pub(crate) const CLASS_EXCEPTION: u32 = BUILTIN_CLASS_BASE + 16;
pub(crate) const CLASS_PATH: u32 = BUILTIN_CLASS_BASE + 17;
pub(crate) const CLASS_ENUM: u32 = BUILTIN_CLASS_BASE + 18;
pub(crate) const CLASS_BYTEARRAY: u32 = BUILTIN_CLASS_BASE + 19;

// The universal word. Low three bits: xx1 small int (the `int` word itself), 000 record
// pointer (the class word itself), 010 exact str, 100 runtime object, 110 immediate.
// Word 0 is "no value": an error return or an unbound slot.
pub(crate) const DYN_TAG_MASK: DynWord = 7;
pub(crate) const DYN_TAG_RECORD: DynWord = 0;
pub(crate) const DYN_TAG_STR: DynWord = 2;
pub(crate) const DYN_TAG_OBJECT: DynWord = 4;
pub(crate) const DYN_TAG_IMMEDIATE: DynWord = 6;
pub(crate) const DYN_NONE: DynWord = 0x06;
pub(crate) const DYN_FALSE: DynWord = 0x0E;
pub(crate) const DYN_TRUE: DynWord = 0x16;
pub(crate) const DYN_NOT_IMPLEMENTED: DynWord = 0x1E;
pub(crate) const DYN_ELLIPSIS: DynWord = 0x26;
/// The runtime word kind of a universal word in buffers, record fields and boxes.
pub(crate) const DYN_WORD_KIND: u32 = 15;
