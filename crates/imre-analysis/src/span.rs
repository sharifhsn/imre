//! Bound operations on native UTF-8 or byte spans. The method and receiver
//! type travel with an escaped callable. Only the span itself is stored.
use crate::Kind;
use imre_ir::{Program, Symbol, native::Signature};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpanMethod {
    pub binary: bool,
    pub op: SpanOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanResult {
    Predicate,
    Same,
    Parts,
}

macro_rules! spans {
    ($($op:ident:$name:literal($min:literal,$max:literal)->$result:ident,)+)=>{
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum SpanOp {$($op,)+}
        impl SpanOp {
            fn named(name:&str)->Option<Self>{
                match name {$($name=>Some(Self::$op),)+ _=>None}
            }
            pub fn result(self)->SpanResult{
                match self {$(Self::$op=>SpanResult::$result,)+}
            }
            fn signature(self)->Signature<3>{
                let (name,required,positional)=match self {
                    $(Self::$op=>($name,$min,$max),)+
                };
                // Empty strings are never source keyword names.
                let names=match self {
                    Self::Split=>["sep","maxsplit",""],
                    Self::SplitLines=>["keepends","",""],
                    _=>["","",""],
                };
                Signature{name,names,required,positional}
            }
        }
    }
}

spans! {
    StartsWith: "startswith"(1,3) -> Predicate,
    EndsWith: "endswith"(1,3) -> Predicate,
    Strip: "strip"(0,1) -> Same,
    LStrip: "lstrip"(0,1) -> Same,
    RStrip: "rstrip"(0,1) -> Same,
    IsSpace: "isspace"(0,0) -> Predicate,
    IsAscii: "isascii"(0,0) -> Predicate,
    RemovePrefix: "removeprefix"(1,1) -> Same,
    RemoveSuffix: "removesuffix"(1,1) -> Same,
    Split: "split"(0,2) -> Parts,
    SplitLines: "splitlines"(0,1) -> Parts,
    Join: "join"(1,1) -> Same,
}

impl SpanMethod {
    pub fn named(kind: Kind, name: &str) -> Option<Self> {
        kind.span().then_some(Self {
            binary: kind == Kind::Bytes,
            op: SpanOp::named(name)?,
        })
    }
    pub fn bind<'a, T>(
        self,
        p: &Program,
        args: &'a [T],
        keys: &[Symbol],
    ) -> Result<[Option<&'a T>; 3], String> {
        self.op.signature().bind(p, args, keys)
    }
    pub fn receiver(self) -> Kind {
        if self.binary { Kind::Bytes } else { Kind::Str }
    }
    pub fn result(self) -> Kind {
        match self.op.result() {
            SpanResult::Predicate => Kind::Bool,
            SpanResult::Same => self.receiver(),
            SpanResult::Parts => Kind::List,
        }
    }
}
