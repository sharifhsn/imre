//! The semantic ABI of native primitives. Argument binding is independent
//! of evaluation order. Both the solver and the physical emitter use it
//! after Python has evaluated the original argument vector.
use crate::{Class, NativeClass, Program, Symbol, syntax};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Handle {
    /// Exact class of an immutable parsed node.
    Node(Class),
    /// The concrete class is one of the descendants of this base.
    Family(Class),
    /// Node sequence borrowed from its parent, with this element base.
    Children(Class),
    /// An indirectly selected list can contain nodes, absent elements
    /// (Dict.keys, arguments.kw_defaults) or identifiers (Global.names).
    Items(Class),
    /// A borrowed tuple of static text entries, no node lifetime required.
    Names,
}

pub struct Signature<const N: usize> {
    pub name: &'static str,
    pub names: [&'static str; N],
    pub required: usize,
    pub positional: usize,
}

impl<const N: usize> Signature<N> {
    pub fn bind<'a, T>(
        &self,
        p: &Program,
        args: &'a [T],
        keys: &[Symbol],
    ) -> Result<[Option<&'a T>; N], String> {
        let count = args
            .len()
            .checked_sub(keys.len())
            .ok_or("malformed native call")?;
        if count > self.positional {
            return Err(format!(
                "{}() takes at most {} positional arguments",
                self.name, self.positional
            ));
        }
        let mut slots = [None; N];
        for (i, arg) in args[..count].iter().enumerate() {
            slots[i] = Some(arg);
        }
        for (&key, arg) in keys.iter().zip(&args[count..]) {
            let name = p.name(key);
            let Some(i) = self.names.iter().position(|&s| s == name) else {
                return Err(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    self.name
                ));
            };
            if slots[i].replace(arg).is_some() {
                return Err(format!(
                    "{}() got multiple values for argument '{name}'",
                    self.name
                ));
            }
        }
        if let Some(i) = slots[..self.required].iter().position(Option::is_none) {
            return Err(format!(
                "{}() missing required argument '{}'",
                self.name, self.names[i]
            ));
        }
        Ok(slots)
    }
}

pub const COMPILE: Signature<7> = Signature {
    name: "compile",
    names: [
        "source",
        "filename",
        "mode",
        "flags",
        "dont_inherit",
        "optimize",
        "_feature_version",
    ],
    required: 3,
    positional: 6,
};

pub const OPEN: Signature<8> = Signature {
    name: "open",
    names: [
        "file",
        "mode",
        "buffering",
        "encoding",
        "errors",
        "newline",
        "closefd",
        "opener",
    ],
    required: 1,
    positional: 8,
};

pub const ONLY_AST: i64 = 1024;
pub const TYPE_COMMENTS: i64 = 4096;
pub const TOP_LEVEL_AWAIT: i64 = 8192;

impl Program {
    pub fn syntax_class(&self, kind: syntax::Kind) -> Option<Class> {
        self.classes
            .iter()
            .position(|d| d.native == Some(NativeClass::Syntax(kind)))
            .map(Class::at)
    }
    pub fn syntax_kind(&self, c: Class) -> Option<syntax::Kind> {
        match self.class(c).native? {
            NativeClass::Syntax(k) => Some(k),
        }
    }
    pub fn syntax_node(&self, kind: syntax::Kind) -> Option<Handle> {
        let class = self.syntax_class(kind)?;
        Some(
            if syntax::Kind::ALL
                .iter()
                .any(|&c| c != kind && c.schema().parent == kind)
            {
                Handle::Family(class)
            } else {
                Handle::Node(class)
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Projection {
    Children(u32, Handle),
    Node(u32, Handle),
    Position(u32),
    Field(u32, syntax::Domain),
    Names(syntax::Metadata),
}

impl Program {
    /// Resolve to a fixed offset only when every possible concrete class
    /// agrees on its field type and ordinal.
    pub fn project_handle(&self, handle: Handle, name: &str) -> Option<Projection> {
        let base = match handle {
            Handle::Node(c) | Handle::Family(c) => self.syntax_kind(c)?,
            _ => return None,
        };
        if let Some(names) = syntax::Metadata::named(name) {
            return Some(Projection::Names(names));
        }
        if let Some((slot, field)) = base.field_projection(name) {
            let slot = u32::try_from(slot).ok()?;
            return match field.layout {
                syntax::Layout::Nodes(k) => Some(Projection::Children(
                    slot,
                    Handle::Children(self.syntax_class(k)?),
                )),
                syntax::Layout::Node(k) if !field.optional => {
                    Some(Projection::Node(slot, self.syntax_node(k)?))
                }
                _ => Some(Projection::Field(slot, field.domain())),
            };
        }
        if base.schema().located {
            return syntax::location_index(name).map(|index| Projection::Position(index as u32));
        }
        None
    }
}

pub const COMPLEX: Signature<2> = Signature {
    name: "complex",
    names: ["real", "imag"],
    required: 0,
    positional: 2,
};

pub const ORDER: Signature<2> = Signature {
    name: "sort",
    names: ["key", "reverse"],
    required: 0,
    positional: 0,
};

/// Native scalar signatures must agree at export resolution, abstract
/// application and code generation. These functions accept positional
/// arguments only. The scalar result is independent of input layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Real,
    Integer,
    Predicate,
}

macro_rules! math {
    ($($op:ident: $name:literal ($min:literal, $max:literal) -> $result:ident,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Math { $($op,)+ }
        impl Math {
            pub fn named(name:&str)->Option<Self>{
                match name { $($name => Some(Self::$op),)+ _=>None }
            }
            pub fn name(self)->&'static str {
                match self { $(Self::$op => $name,)+ }
            }
            pub fn result(self)->Scalar {
                match self { $(Self::$op=> Scalar::$result,)+ }
            }
            fn arity(self)->(usize,usize) {
                match self { $(Self::$op=> ($min,$max),)+ }
            }
        }
    }
}

math! {
    Sqrt: "sqrt"(1,1) -> Real,
    Sin: "sin"(1,1) -> Real,
    Cos: "cos"(1,1) -> Real,
    Acos: "acos"(1,1) -> Real,
    Exp: "exp"(1,1) -> Real,
    Lgamma: "lgamma"(1,1) -> Real,
    Log: "log"(1,2) -> Real,
    Log2: "log2"(1,1) -> Real,
    Log10: "log10"(1,1) -> Real,
    Fabs: "fabs"(1,1) -> Real,
    Copysign: "copysign"(2,2) -> Real,
    Floor: "floor"(1,1) -> Integer,
    Ceil: "ceil"(1,1) -> Integer,
    IsFinite: "isfinite"(1,1) -> Predicate,
    IsNan: "isnan"(1,1) -> Predicate,
    IsInf: "isinf"(1,1) -> Predicate,
}

impl Math {
    pub fn bind(self, count: usize, keys: &[Symbol]) -> Result<(), String> {
        let name = self.name();
        if !keys.is_empty() {
            return Err(format!("math.{name}() takes no keyword arguments"));
        }
        let (min, max) = self.arity();
        if (min..=max).contains(&count) {
            return Ok(());
        }
        Err(match (min, max) {
            (1, 1) => format!("math.{name}() takes exactly one argument ({count} given)"),
            (a, b) if a == b => format!("{name} expected {a} arguments, got {count}"),
            _ if count < min => format!("{name} expected at least {min} argument, got {count}"),
            _ => format!("{name} expected at most {max} arguments, got {count}"),
        })
    }
}

/// Indices in the original operand vector, excluding the callable.
/// Absence of default differs from an explicitly supplied None.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extremum {
    pub positional: usize,
    pub key: Option<usize>,
    pub default: Option<usize>,
}

impl Extremum {
    pub fn bind(
        p: &Program,
        op: crate::Builtin,
        count: usize,
        keys: &[Symbol],
    ) -> Result<Self, String> {
        let name = match op {
            crate::Builtin::Min => "min",
            crate::Builtin::Max => "max",
            _ => return Err("expected min or max".into()),
        };
        let positional = count
            .checked_sub(keys.len())
            .ok_or("malformed native call")?;
        if positional == 0 {
            return Err(format!("{name} expected at least 1 argument, got 0"));
        }
        if keys.len() > 2 {
            return Err(format!(
                "{name}() takes at most 2 keyword arguments ({} given)",
                keys.len()
            ));
        }
        let mut result = Self {
            positional,
            key: None,
            default: None,
        };
        for (i, &id) in keys.iter().enumerate() {
            let slot = match p.name(id) {
                "key" => &mut result.key,
                "default" => &mut result.default,
                other => {
                    return Err(format!(
                        "{name}() got an unexpected keyword argument '{other}'"
                    ));
                }
            };
            if slot.replace(positional + i).is_some() {
                return Err(format!(
                    "{name}() got multiple values for keyword argument '{}'",
                    p.name(id)
                ));
            }
        }
        if positional > 1 && result.default.is_some() {
            return Err(format!(
                "Cannot specify a default for {name}() with multiple positional arguments"
            ));
        }
        Ok(result)
    }
}
