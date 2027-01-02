use std::collections::HashMap;
use std::sync::Arc;

macro_rules! index {
    ($($kind:ident),+ $(,)?) => {$(
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(transparent)]
        pub struct $kind(u32);

        impl $kind {
            pub const fn new(id: u32) -> Self { Self(id) }
            pub const fn index(self) -> usize { self.0 as usize }
            pub const fn raw(self) -> u32 { self.0 }
            pub fn at(index: usize) -> Self {
                Self(index.try_into().expect(concat!("too many ", stringify!($kind), " entries")))
            }
        }
    )+}
}

index!(
    File, Symbol, Func, Class, BlockId, Value, EdgeId, DataId, Blob, PatternId, RenderId
);

/// None is the common positional-only call. Reserve zero in the stored
/// row so an optional keyword table index still takes just four bytes.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Keywords(std::num::NonZeroU32);

impl Keywords {
    pub const fn new(id: u32) -> Self {
        Self(std::num::NonZeroU32::new(id.wrapping_add(1)).expect("too many keyword rows"))
    }
    pub const fn index(self) -> usize {
        self.raw() as usize
    }
    pub const fn raw(self) -> u32 {
        self.0.get() - 1
    }
    pub fn at(index: usize) -> Self {
        Self::new(index.try_into().expect("too many keyword rows"))
    }
}

/// Text names and binary literals share the interning algorithm but
/// have different typed IDs. Invalid UTF-8 never enters a Symbol.
macro_rules! pool {
    ($name:ident,$id:ident,$item:ty) => {
        #[derive(Default, Clone, Debug)]
        pub struct $name {
            lookup: HashMap<Arc<$item>, $id>,
            rows: Vec<Arc<$item>>,
        }
        impl $name {
            pub fn intern(&mut self, s: &$item) -> $id {
                if let Some(existing) = self.find(s) {
                    return existing;
                }
                let id = $id::at(self.rows.len());
                let key = Arc::<$item>::from(s);
                self.lookup.insert(key.clone(), id);
                self.rows.push(key);
                id
            }
            pub fn find(&self, s: &$item) -> Option<$id> {
                self.lookup.get(s).copied()
            }
            pub fn get(&self, s: $id) -> &$item {
                &self.rows[s.index()]
            }
            pub fn contains(&self, s: $id) -> bool {
                s.index() < self.rows.len()
            }
        }
    };
}
pool!(Names, Symbol, str);
pool!(BinaryLiterals, Blob, [u8]);
