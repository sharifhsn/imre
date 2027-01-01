//! Operation-specific entry points allow dead-code elimination at link time.
use super::Kind;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AstType {
    /// A known Python class or abstract base. The file owns the payload.
    Node(Kind),
    /// Static handle for a closed set of node classes in the compiler.
    Alternatives(u32),
    /// A field selected by a runtime name, or a constant's tagged value.
    Field,
}

/// Keep ABI names, compiler operations and native exports in sync.
#[macro_export]
macro_rules! python_ast_operations {
    ($consumer:ident) => {
        $crate::python_ast_operations!(@names $consumer;
            Parse, Version, AsNode, ClassName, Fields, Attributes, Get, Has, GetDefaultNone, GetDefaultText, GetDefaultInt,
            SetNone, SetText, SetInt, Delete, Position, OptionalPosition, ReadOptionalInt,
            PositionOrInt, OptionalPositionOrInt,
            ReadNode, ReadNodes, ReadText, ReadTexts, ReadInt, ReadOptionalText,
            IsNode, IsList, IsNone, IsStr, IsInt, IsBool, IsFloat, IsBytes,
            AsText, AsInt, Elements, Repr, Same, AsObject,
        );
    };
    (@names $consumer:ident; $($op:ident,)*) => {
        $consumer! { $($op => concat!("imre_ast_v1_", stringify!($op)),)* }
    };
}

macro_rules! define_operations {
    ($($op:ident => $symbol:expr,)*) => {
        #[derive(Clone,Copy,Debug,Eq,PartialEq)]
        pub enum AstOp { $($op,)* }

        impl AstOp {
            pub const ALL: &'static [Self] = &[$(Self::$op,)*];
            pub const fn symbol(self) -> &'static str {
                match self { $(Self::$op => $symbol,)* }
            }
        }
    };
}

python_ast_operations!(define_operations);
