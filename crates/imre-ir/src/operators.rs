//! Python's implicit operator slots. A dispatch schedule records the
//! class-lookup decisions only. Its methods are ordinary SSA calls and
//! a runtime NotImplemented result resumes the schedule.
use crate::{Binary, Compare, Op, Protocol};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Operator {
    Binary(Binary),
    Augment(Binary),
    Compare(Compare),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OperatorArm {
    Left,
    Right,
    // object.__ne__ delegates to __eq__ and negates a concrete result.
    NegateLeft,
    NegateRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OperatorOrder {
    pub op: Operator,
    pub inplace: bool,
    pub first: Option<OperatorArm>,
    pub second: Option<OperatorArm>,
}

impl Operator {
    pub fn from_op(op: Op) -> Option<Self> {
        Some(match op {
            Op::Binary(b) => Self::Binary(b),
            Op::Augment(b) => Self::Augment(b),
            Op::Compare(c) if c.reflected().is_some() => Self::Compare(c),
            _ => return None,
        })
    }

    pub fn operation(self) -> Op {
        match self {
            Self::Binary(b) => Op::Binary(b),
            Self::Augment(b) => Op::Augment(b),
            Self::Compare(c) => Op::Compare(c),
        }
    }

    pub fn hook(self, right: bool) -> Protocol {
        match self {
            Self::Binary(b) | Self::Augment(b) if right => Protocol::Reflected(b),
            Self::Binary(b) | Self::Augment(b) => Protocol::Forward(b),
            Self::Compare(c) => Protocol::Rich(if right {
                c.reflected().expect("rich comparison")
            } else {
                c
            }),
        }
    }

    pub fn error(self, lhs: &str, rhs: &str) -> String {
        match self {
            Self::Compare(c) => format!(
                "'{}' not supported between instances of '{lhs}' and '{rhs}'",
                c.rich_slot().0
            ),
            Self::Binary(b) | Self::Augment(b) => {
                let symbol = if self == Self::Binary(Binary::Pow) {
                    "** or pow()"
                } else {
                    b.slot().0
                };
                let suffix = if matches!(self, Self::Augment(_)) {
                    "="
                } else {
                    ""
                };
                format!("unsupported operand type(s) for {symbol}{suffix}: '{lhs}' and '{rhs}'")
            }
        }
    }
}

type Members = &'static [&'static str];

impl Binary {
    /// Keep the spelling, forward, reflected and in-place slots together.
    pub(crate) fn slot(self) -> (&'static str, Members, Members, Members) {
        macro_rules! slot {
            ($symbol:literal,$name:literal) => {
                (
                    $symbol,
                    &[concat!("__", $name, "__")],
                    &[concat!("__r", $name, "__")],
                    &[concat!("__i", $name, "__")],
                )
            };
        }
        match self {
            Self::Add => slot!("+", "add"),
            Self::Sub => slot!("-", "sub"),
            Self::Mul => slot!("*", "mul"),
            Self::MatMul => slot!("@", "matmul"),
            Self::TrueDiv => slot!("/", "truediv"),
            Self::FloorDiv => slot!("//", "floordiv"),
            Self::Rem => slot!("%", "mod"),
            Self::Pow => slot!("**", "pow"),
            Self::And => slot!("&", "and"),
            Self::Or => slot!("|", "or"),
            Self::Xor => slot!("^", "xor"),
            Self::Shl => slot!("<<", "lshift"),
            Self::Shr => slot!(">>", "rshift"),
        }
    }
}

impl Compare {
    pub fn reflected(self) -> Option<Self> {
        self.rich_slot().2
    }
    pub(crate) fn rich_slot(self) -> (&'static str, Members, Option<Self>) {
        match self {
            Self::Eq => ("==", &["__eq__"], Some(Self::Eq)),
            Self::Ne => ("!=", &["__ne__"], Some(Self::Ne)),
            Self::Lt => ("<", &["__lt__"], Some(Self::Gt)),
            Self::Le => ("<=", &["__le__"], Some(Self::Ge)),
            Self::Gt => (">", &["__gt__"], Some(Self::Lt)),
            Self::Ge => (">=", &["__ge__"], Some(Self::Le)),
            _ => ("", &[], None),
        }
    }
}
