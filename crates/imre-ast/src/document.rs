//! Each document operation has its own native symbol, so a JSON edit
//! doesn't link the TOML parser and writer. Bump the prefix on ABI changes.

/// Call a macro with each operation and its linker name.
#[macro_export]
macro_rules! document_operations {
    ($consumer:ident) => {
        $crate::document_operations!(@names $consumer;
            Null,
            EmptyMap,
            EmptyList,
            FromStr,
            FromBool,
            FromInt,
            FromFloat,
            FromJson,
            WrapList,
            WrapMap,
            MapView,
            ListView,
            AsStr,
            RequireMap,
            RequireList,
            IsNull,
            IsMap,
            IsList,
            IsStr,
            Repr,
            Truth,
            ParseToml,
            DumpToml,
            UpdateMap,
            PopDefault,
            ReplaceItems,
            SetItem,
            WriteToml,
            BoxNullMap,
            FreezeMap,
            ParseTomllib,
            GetReceiver,
            SetDefaultReceiver,
            ItemsReceiver,
            SetDefault,
            EqualsStr,
            PopReceiver,
            GetItem,
            ContainsStr,
            ParseJson,
            ParseJsonBytes,
        );
    };
    (@names $consumer:ident; $($op:ident,)*) => {
        $consumer! { $($op => concat!("imre_document_v2_", stringify!($op)),)* }
    };
}

macro_rules! define_operations {
    ($($op:ident => $symbol:expr,)*) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub enum DocumentOp { $($op,)* }

        impl DocumentOp {
            pub const ALL: &'static [Self] = &[$(Self::$op,)*];

            pub const fn symbol(self) -> &'static str {
                match self { $(Self::$op => $symbol,)* }
            }
        }
    };
}

document_operations!(define_operations);
