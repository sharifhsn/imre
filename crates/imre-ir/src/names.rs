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
    File, Symbol, Func, Class, Keywords, BlockId, Value, EdgeId, DataId
);

#[derive(Default, Clone, Debug)]
pub struct Names {
    lookup: HashMap<Arc<str>, Symbol>,
    rows: Vec<Arc<str>>,
}

impl Names {
    pub fn intern(&mut self, s: &str) -> Symbol {
        if let Some(existing) = self.find(s) {
            return existing;
        }
        let id = Symbol::at(self.rows.len());
        let key = Arc::<str>::from(s);
        self.lookup.insert(key.clone(), id);
        self.rows.push(key);
        id
    }

    pub fn find(&self, s: &str) -> Option<Symbol> {
        self.lookup.get(s).copied()
    }
    pub fn get(&self, s: Symbol) -> &str {
        &self.rows[s.index()]
    }
    pub fn contains(&self, s: Symbol) -> bool {
        s.index() < self.rows.len()
    }
}
