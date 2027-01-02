//! Turn an observed str % operands into ordered field conversions. Ruff
//! parses the template. The typed solver supplies tuple shape. A proof
//! at the use site is rechecked after each inserted hook has been solved.
use imre_analysis::Frame;
use imre_ir::*;
use ruff_python_literal::cformat::{
    CConversionFlags as Flags, CFormatPart, CFormatPrecision as Precision,
    CFormatQuantity as Quantity, CFormatSpec, CFormatString,
};

enum Part {
    Text(Symbol),
    Value(Option<Symbol>, Option<Presentation>, Option<RenderId>),
}

pub(super) struct Format {
    source: PatternId,
    args: [Value; 2],
    tuple: Option<u32>,
    parts: Vec<Part>,
    pub(super) error: Option<Symbol>,
}

fn amount(q: &Quantity) -> Option<u32> {
    match q {
        Quantity::Amount(n) => u32::try_from(*n).ok(),
        Quantity::FromValuesTuple => None,
    }
}

fn field(spec: &CFormatSpec) -> Option<(Option<Presentation>, Option<RenderSpec>)> {
    let width = match &spec.min_field_width {
        None => 0,
        Some(q) => amount(q)?,
    };
    let precision = match &spec.precision {
        None => None,
        Some(Precision::Dot) => Some(0),
        Some(Precision::Quantity(q)) => Some(amount(q)?),
    };
    let conversion = match spec.format_char {
        's' => Some(Presentation::Str),
        'r' => Some(Presentation::Repr),
        'a' => Some(Presentation::Ascii),
        c if "diuoxXceEfFgG".contains(c) => None,
        _ => return None,
    };
    if conversion.is_some() && width == 0 && precision.is_none() {
        return Some((conversion, None));
    }
    let flags = |f| spec.flags.contains(f);
    Some((
        conversion,
        Some(RenderSpec {
            code: if conversion.is_some() {
                's'
            } else {
                spec.format_char
            },
            alternate: flags(Flags::ALTERNATE_FORM),
            zero: flags(Flags::ZERO_PAD),
            left: flags(Flags::LEFT_ADJUST),
            plus: flags(Flags::SIGN_CHAR),
            blank: flags(Flags::BLANK_SIGN),
            width,
            precision,
        }),
    ))
}

pub(super) fn resolve(
    p: &mut VerifiedProgram,
    fr: &Frame,
    body: &Body,
    v: Value,
) -> Option<Format> {
    if !matches!(
        body.op(v),
        Op::Binary(Binary::Rem) | Op::Augment(Binary::Rem)
    ) {
        return None;
    }
    let [left, right] = *body.args(v) else {
        return None;
    };
    let literal = fr.fact(left).text()?;
    let input = fr.fact(right);
    let template = p.name(literal).parse::<CFormatString>().ok()?;
    let mut mapping = false;
    let mut count = 0;
    let mut fields = vec![];
    for (_, part) in template.iter() {
        if let CFormatPart::Spec(spec) = part {
            if count == 0 {
                mapping = spec.mapping_key.is_some();
            }
            if mapping != spec.mapping_key.is_some() {
                return None;
            }
            fields.push(field(spec)?);
            count += 1;
        }
    }
    // A mapping lookup and conversion can have side effects. Do not
    // prefetch or combine them. Mixed mapping and positional operations
    // need the full format state machine.
    let input = input.format_input(mapping || count == 0)?;
    let tuple = match input {
        FormatInput::Tuple(n) => Some(n),
        _ => None,
    };
    let available = if mapping {
        match input {
            FormatInput::Dict => count,
            FormatInput::Sequence => return None, // must perform the actual string subscript
            _ => 0,
        }
    } else if count == 0 && matches!(input, FormatInput::Dict | FormatInput::Sequence) {
        0
    } else {
        tuple.unwrap_or(1)
    };
    let error = match count.cmp(&available) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater if mapping => Some(p.intern("format requires a mapping")),
        std::cmp::Ordering::Greater => Some(p.intern("not enough arguments for format string")),
        std::cmp::Ordering::Less => {
            Some(p.intern("not all arguments converted during string formatting"))
        }
    };
    // Even on an arity error, preceding conversions must run in order.
    fields.truncate(available as usize);
    let mut fields = fields.into_iter();
    let parts = template
        .iter()
        .map_while(|(_, part)| {
            Some(match part {
                CFormatPart::Literal(text) => Part::Text(p.intern(text)),
                CFormatPart::Spec(spec) => {
                    let (convert, format) = fields.next()?;
                    Part::Value(
                        spec.mapping_key.as_deref().map(|k| p.intern(k)),
                        convert,
                        format.map(|spec| p.add_field(spec)),
                    )
                }
            })
        })
        .collect();
    let source = p.add_pattern(Interpolation { literal, input });
    Some(Format {
        source,
        args: [left, right],
        tuple,
        parts,
        error,
    })
}

impl Format {
    pub(super) fn apply(self, e: &mut Builder, b: BlockId, exit: BlockId, at: Span) {
        e.emit(b, Op::CheckPattern(self.source), &self.args, at);
        let operand = self.args[1];
        let tuple = self.tuple.map(|n| e.emit(b, Op::Unpack(n), &[operand], at));
        let mut i = 0;
        let mut pieces = Vec::with_capacity(self.parts.len());
        for part in self.parts {
            pieces.push(match part {
                Part::Text(text) => e.emit(b, Op::Str(text), &[], at),
                Part::Value(key, conversion, format) => {
                    let mut value = if let Some(tuple) = tuple {
                        let x = e.emit(b, Op::Project(i), &[tuple], at);
                        i += 1;
                        x
                    } else if let Some(name) = key {
                        let key = e.emit(b, Op::Str(name), &[], at);
                        e.emit(b, Op::Index, &[operand, key], at)
                    } else {
                        operand
                    };
                    if let Some(mode) = conversion {
                        value = e.emit(b, Op::Format(mode), &[value], at);
                    }
                    if let Some(field) = format {
                        value = e.emit(b, Op::Render(field), &[value], at);
                    }
                    value
                }
            });
        }
        if let Some(message) = self.error {
            e.raise_message(b, ErrorClass::TypeError, message, at);
            return;
        }
        let result = match pieces.as_slice() {
            [one] => *one,
            _ => e.emit(b, Op::JoinText, &pieces, at),
        };
        let edge = e.edge(exit, &[result]);
        e.end(b, Term::Jump(edge), at);
    }
}
