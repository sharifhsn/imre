use super::*;

fn op_symbol(op: Compare) -> ResultC<&'static str> {
    use Compare::*;
    Ok(match op {
        Eq | Is => "==",
        Ne | IsNot => "!=",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        _ => return Err("expected scalar comparison".into()),
    })
}

impl Emit<'_> {
    pub(super) fn unary(&self, op: Unary, x: &View, dst: Ty) -> ResultC<String> {
        self.each(x, |x| {
            let s = &x.code;
            if op == Unary::Not {
                return Ok(format!("!({})", self.truth(x)?));
            }
            if x.ty == Ty::COMPLEX {
                let e = match op {
                    Unary::Pos => s.clone(),
                    Unary::Neg => format!("cx(-({s}).real,-({s}).imag)"),
                    _ => return Err("invalid complex unary operation".into()),
                };
                return self.convert(&View::new(Ty::COMPLEX, e), dst);
            }
            if x.ty == Ty::FLOAT {
                let e = match op {
                    Unary::Pos => s.clone(),
                    Unary::Neg => format!("-({s})"),
                    _ => return Err("invalid floating point unary operation".into()),
                };
                return self.convert(&View::new(Ty::FLOAT, e), dst);
            }
            let result = self.p.types.integer_result(dst)?;
            let wide = x.ty == Ty::INTEGER || result == Ty::INTEGER;
            let ty = if wide { Ty::INTEGER } else { Ty::WORD };
            let a = self.as_int(x, ty)?;
            let value = match (op, wide) {
                (Unary::Neg, true) => format!("int_neg({a})"),
                (Unary::Neg, false) => format!("neg64({a})"),
                (Unary::Invert, true) => format!("int_invert({a})"),
                (Unary::Invert, false) => format!("(~({a}))"),
                (Unary::Pos, _) => a,
                _ => unreachable!(),
            };
            self.convert(&View::new(ty, value), dst)
        })
    }

    pub(super) fn binary(&self, op: Binary, l: &View, r: &View, dst: Ty) -> ResultC<String> {
        let path = self.p.types.binary_path(op, l.ty, r.ty, dst)?;
        self.planned_binary(op, path, l, r, dst)
    }

    pub(super) fn planned_binary(
        &self,
        op: Binary,
        path: NumberPath,
        x: &View,
        y: &View,
        dst: Ty,
    ) -> ResultC<String> {
        use Binary::*;
        use NumberPath as P;
        if path == P::Alternatives {
            return self.each(x, |l| self.each(y, |r| self.binary(op, l, r, dst)));
        }
        if path == P::TypeError {
            return Ok(format!(
                "(fail(&IM_TypeError,\"unsupported operand types\"),({}){{0}})",
                t(dst)
            ));
        }
        if path == P::Complex {
            let e = self.complex_binary(op, x, y)?;
            return self.convert(&View::new(Ty::COMPLEX, e), dst);
        }
        if matches!(path, P::WordRatio | P::WideRatio) {
            let e = if path == P::WordRatio {
                format!("ratio64({},{})", x.code, y.code)
            } else {
                format!(
                    "int_div({},{})",
                    self.as_int(x, Ty::INTEGER)?,
                    self.as_int(y, Ty::INTEGER)?
                )
            };
            return self.convert(&View::new(Ty::FLOAT, e), dst);
        }
        if path == P::UnsignedDivision {
            let a = self.as_int(x, Ty::WORD)?;
            let b = self.as_int(y, Ty::WORD)?;
            let operator = if op == FloorDiv { "/" } else { "%" };
            // Keep the explicit zero check even if an invalid physical plan
            // reaches code generation. Constant denominators fold it away.
            let expr = format!(
                "(({b})==0 ? (fail(&IM_ZeroDivisionError,\"division by zero\"),INT64_C(0)) : signed_bits((bits)({a}){operator}(bits)({b})))"
            );
            return self.convert(&View::new(Ty::WORD, expr), dst);
        }
        if matches!(path, P::Float | P::NonzeroFloatDivision) {
            let a = self.as_float(x)?;
            let b = self.as_float(y)?;
            let e = match op {
                Add => format!("(({a})+({b}))"),
                Sub => format!("(({a})-({b}))"),
                Mul => format!("(({a})*({b}))"),
                TrueDiv if path == P::NonzeroFloatDivision => format!("(({a})/({b}))"),
                TrueDiv => format!("true_div({a},{b})"),
                FloorDiv | Rem => format!("float_divmod({a},{b},{})", op == FloorDiv),
                Pow => format!("power_double({a},{b})"),
                _ => return Err("unsupported floating point operation".into()),
            };
            return self.convert(&View::new(Ty::FLOAT, e), dst);
        }
        if path == P::Boolean {
            let symbol = match op {
                And => "&",
                Or => "|",
                _ => "^",
            };
            let b = format!("(bool)(({}){symbol}({}))", x.code, y.code);
            return self.convert(&View::new(Ty::BOOL, b), dst);
        }
        let wide = path == P::Checked;
        let ty = if wide { Ty::INTEGER } else { Ty::WORD };
        let a = self.as_int(x, ty)?;
        let b = self.as_int(y, ty)?;
        let fun = match op {
            Add => "add",
            Sub => "sub",
            Mul => "mul",
            Rem => "rem",
            FloorDiv => "floor",
            Pow => "pow",
            Shl => "shl",
            Shr => "shr",
            And => "and",
            Or => "or",
            Xor => "xor",
            _ => return Err("unsupported integer operation".into()),
        };
        let result = if wide {
            format!("int_{fun}({a},{b})")
        } else {
            match op {
                And => format!("(({a})&({b}))"),
                Or => format!("(({a})|({b}))"),
                Xor => format!("(({a})^({b}))"),
                _ => format!("{fun}64({a},{b})"),
            }
        };
        let value = self.convert(&View::new(ty, result), dst)?;
        if op == Pow
            && let Layout::Variant(arms) = self.layout(dst)
            && arms.iter().any(|(_, part)| *part == Ty::FLOAT)
        {
            let neg = if wide {
                format!("int_cmp({b},small(0))<0")
            } else {
                format!("({b})<0")
            };
            let power = format!("power_double({},{})", self.as_float(x)?, self.as_float(y)?);
            let float = self.convert(&View::new(Ty::FLOAT, power), dst)?;
            return Ok(format!("({neg} ? {float} : {value})"));
        }
        Ok(value)
    }

    fn complex_binary(&self, op: Binary, x: &View, y: &View) -> ResultC<String> {
        use Binary::*;
        let cx = |v: &View| -> ResultC<String> {
            if v.ty == Ty::COMPLEX {
                Ok(v.code.clone())
            } else {
                Ok(format!("cx({},0)", self.as_float(v)?))
            }
        };
        if op == Pow {
            return Ok(format!("cx_power({},{})", cx(x)?, cx(y)?));
        }
        if x.ty == Ty::COMPLEX && y.ty == Ty::COMPLEX {
            let fun = match op {
                Add => "cx_add",
                Sub => "cx_sub",
                Mul => "cx_mul",
                TrueDiv => "cx_div",
                _ => return Err("invalid complex operation".into()),
            };
            let suffix = if op == TrueDiv { ",false" } else { "" };
            return Ok(format!("{fun}({},{}{suffix})", x.code, y.code));
        }
        let left = x.ty == Ty::COMPLEX;
        let (z, s) = if left {
            (&x.code, self.as_float(y)?)
        } else {
            (&y.code, self.as_float(x)?)
        };
        Ok(match op {
            Add => format!("cx(({z}).real+({s}),({z}).imag)"),
            Sub if left => format!("cx(({z}).real-({s}),({z}).imag)"),
            Sub => format!("cx(({s})-({z}).real,-({z}).imag)"),
            Mul => format!("cx_scale({z},{s})"),
            TrueDiv if left => format!("cx_by_real({z},{s})"),
            TrueDiv => format!("cx_div(cx({s},0),{z},true)"),
            _ => return Err("invalid mixed complex operation".into()),
        })
    }

    pub(super) fn compare(&self, op: Compare, l: &View, r: &View) -> ResultC<String> {
        self.each(l, |x| self.each(r, |y| self.cmp_pair(op, x, y)))
    }

    /// Sequence membership and lexicographic comparison test identity
    /// before equality. Two scalar floats do not carry the provenance
    /// needed to distinguish a shared NaN, even inside a variant.
    pub(super) fn item_equal(&self, l: &View, r: &View) -> ResultC<String> {
        self.each(l, |x| {
            self.each(r, |y| {
                for view in [x, y] {
                    if let Layout::Record(class) | Layout::Nullable(class) = self.layout(view.ty)
                        && self.p.analysis.special(self.p.program, *class, "__eq__")
                            != imre_analysis::Resolution::Absent
                    {
                        return Err("tuple comparison requires rich equality dispatch".into());
                    }
                }
                if x.ty == Ty::FLOAT && y.ty == Ty::FLOAT {
                    return Err("tuple comparison of floats needs NaN identity".into());
                }
                self.cmp_pair(Compare::Eq, x, y)
            })
        })
    }

    /// All tuple elements have already been evaluated. Compare members
    /// left to right, evaluating an ordering only on the first mismatch.
    fn tuple_compare(
        &self,
        op: Compare,
        (x, xs): (&View, &[Ty]),
        (y, ys): (&View, &[Ty]),
    ) -> ResultC<String> {
        let mut expr = format!("({}{}{})", xs.len(), op_symbol(op)?, ys.len());
        for (i, (&t, &u)) in xs.iter().zip(ys).enumerate().rev() {
            let l = View::new(t, format!("({}).a{i}", x.code));
            let r = View::new(u, format!("({}).a{i}", y.code));
            let eq = self.item_equal(&l, &r)?;
            let different = match op {
                Compare::Eq => "false".to_owned(),
                Compare::Ne => "true".to_owned(),
                _ if (t.numeric() && u.span()) || (u.numeric() && t.span()) => {
                    "(fail(&IM_TypeError,\"incomparable tuple items\"),false)".to_owned()
                }
                _ => self.compare(op, &l, &r)?,
            };
            expr = format!("(({eq})?({expr}):({different}))");
        }
        Ok(expr)
    }
    fn cmp_pair(&self, op: Compare, x: &View, y: &View) -> ResultC<String> {
        use Compare::*;
        use Layout as L;
        if matches!(op, In | NotIn) {
            let test = self.contains(x, y)?;
            return Ok(if op == NotIn {
                format!("!({test})")
            } else {
                test
            });
        }
        let symbol = op_symbol(op)?;
        let a = &x.code;
        let b = &y.code;
        let equality = matches!(op, Eq | Ne | Is | IsNot);
        let equal = matches!(op, Eq | Is);
        let left = self.layout(x.ty);
        let right = self.layout(y.ty);
        if equality && x.ty == Ty::EXCEPTION && y.ty == Ty::EXCEPTION {
            return Ok(format!("(({a}).identity{symbol}({b}).identity)"));
        }
        if !matches!(op, Is | IsNot)
            && let (L::Tuple(xs), L::Tuple(ys)) = (left, right)
        {
            return self.tuple_compare(op, (x, xs), (y, ys));
        }
        if equality {
            use imre_ir::native::Handle::Names;
            let pair = match (left, right) {
                (L::Handle(Names), L::Tuple(fields)) => Some((a, b, fields)),
                (L::Tuple(fields), L::Handle(Names)) => Some((b, a, fields)),
                _ => None,
            };
            if let Some((names, tuple, fields)) = pair {
                if matches!(op, Is | IsNot) && !fields.is_empty() {
                    return Err("static tuple has no retained identity".into());
                }
                let mut eq = format!("(({names}).n=={}", fields.len());
                for (i, &ty) in fields.iter().enumerate() {
                    let field = self.compare(
                        Eq,
                        &View::new(Ty::TEXT, format!("({names}).data[{i}]")),
                        &View::new(ty, format!("({tuple}).a{i}")),
                    )?;
                    eq.push_str(&format!(" && ({field})"));
                }
                eq.push(')');
                return Ok(if equal { eq } else { format!("!{eq}") });
            }
        }
        if equality && let (L::Handle(l), L::Handle(r)) = (left, right) {
            use imre_ir::native::Handle::{Children, Items, Names};
            if matches!(l, Names) || matches!(r, Names) {
                if !matches!((l, r), (Names, Names)) {
                    return Ok((!equal).to_string());
                }
                let same = if matches!(op, Is | IsNot) {
                    format!("(({a}).data==({b}).data)")
                } else {
                    format!("im_names_equal({a},{b})")
                };
                return Ok(if equal { same } else { format!("!{same}") });
            }
            let left_list = matches!(l, Children(_) | Items(_));
            if left_list != matches!(r, Children(_) | Items(_)) {
                return Ok((!equal).to_string());
            }
            if left_list && !matches!(op, Is | IsNot) {
                return Err("sequence equality requires comparing borrowed elements".into());
            }
            let same = format!(
                "(({a}).owner==({b}).owner && ({a}).row==({b}).row && ({a}).slot==({b}).slot)"
            );
            return Ok(if equal { same } else { format!("!{same}") });
        }
        if equality && let (L::Target(l, _), L::Target(r, _)) = (left, right) {
            use imre_analysis::Kind;
            if *l == Kind::Object && *r == Kind::Object {
                if self.p.types.payload(x.ty).empty() || self.p.types.payload(y.ty).empty() {
                    return Err("comparison needs an observed object identity".into());
                }
                return Ok(format!("(({a}){symbol}({b}))"));
            }
            if matches!(l, Kind::SyntaxType(_)) || matches!(r, Kind::SyntaxType(_)) {
                let tag = |k: &Kind, s: &str| match k {
                    Kind::SyntaxType(_) => Some(s.to_owned()),
                    Kind::Class(c) => self
                        .p
                        .program
                        .syntax_kind(*c)
                        .map(|k| (k as u8).to_string()),
                    _ => None,
                };
                return Ok(match (tag(l, a), tag(r, b)) {
                    (Some(x), Some(y)) => format!("(({x}){symbol}({y}))"),
                    _ => (!equal).to_string(),
                });
            }
            if *l == Kind::ExceptionType || *r == Kind::ExceptionType {
                let token = |k: &Kind, input: &str| match k {
                    Kind::ExceptionType => Some(input.to_string()),
                    k if self.p.analysis.hierarchy.is_exception(*k) => Some(unwind::token(*k)),
                    _ => None,
                };
                return Ok(match (token(l, a), token(r, b)) {
                    (Some(x), Some(y)) => format!("(({x}){symbol}({y}))"),
                    _ => (!equal).to_string(),
                });
            }
            if l != r {
                return Ok((!equal).to_string());
            }
            if self.p.analysis.singleton(*l) {
                return Ok(equal.to_string());
            }
            if let imre_analysis::Kind::Function(f) = *l
                && self.p.environment(f).is_some()
            {
                return Ok(format!("(({a}){symbol}({b}))"));
            }
            if let imre_analysis::Kind::BoundClass(f, _) = *l
                && matches!(op, Eq | Ne)
            {
                if self.p.environment(f).is_some() {
                    return Ok(format!("(({a}){symbol}({b}))"));
                }
                if self.p.analysis.unique_functions.contains(&f) {
                    return Ok(equal.to_string());
                }
            }
            if let imre_analysis::Kind::Method(f, _) = *l
                && matches!(op, Eq | Ne)
            {
                if self.p.environment(f).is_some() {
                    let same = format!("(({a}).receiver==({b}).receiver && ({a}).env==({b}).env)");
                    return Ok(if equal { same } else { format!("!{same}") });
                }
                if self.p.analysis.unique_functions.contains(&f) {
                    return Ok(format!("(({a}){symbol}({b}))"));
                }
            }
            return Err("comparison requires per-creation callable identity".into());
        }
        if matches!(op, Is | IsNot)
            && let (L::DictView { identity: true, .. }, L::DictView { identity: true, .. }) =
                (left, right)
        {
            return Ok(format!("((void*)({a}){symbol}(void*)({b}))"));
        }
        if equality && (x.ty == Ty::NONE || y.ty == Ty::NONE) {
            let other = if x.ty == Ty::NONE { y } else { x };
            if matches!(self.layout(other.ty), L::Nullable(_)) {
                return Ok(format!("(({}){symbol}NULL)", other.code));
            }
            return Ok(((other.ty == Ty::NONE) == equal).to_string());
        }
        if equality
            && (matches!(left, L::Record(_) | L::Nullable(_))
                && matches!(right, L::Record(_) | L::Nullable(_))
                || matches!(op, Is | IsNot)
                    && matches!(
                        left,
                        L::List(..) | L::Set(_) | L::Dict(..) | L::Iterator { .. }
                    )
                    && left == right)
        {
            return Ok(format!("((void*)({a}){symbol}(void*)({b}))"));
        }
        if matches!(op, Is | IsNot) {
            if x.ty == Ty::BOOL && y.ty == Ty::BOOL {
                return Ok(format!("(({a}){symbol}({b}))"));
            }
            if x.ty != y.ty && !(x.ty.integer() && y.ty.integer()) {
                return Ok((!equal).to_string());
            }
            return Err("identity requires an observable identity representation".into());
        }
        if (x.ty == Ty::COMPLEX || y.ty == Ty::COMPLEX) && matches!(op, Eq | Ne) {
            let (z, other) = if x.ty == Ty::COMPLEX { (a, y) } else { (b, x) };
            let other_code = &other.code;
            let eq = if other.ty == Ty::COMPLEX {
                format!("(({z}).real==({other_code}).real && ({z}).imag==({other_code}).imag)")
            } else if other.ty.numeric() {
                let real =
                    self.cmp_pair(Eq, &View::new(Ty::FLOAT, format!("({z}).real")), other)?;
                format!("(({z}).imag==0 && ({real}))")
            } else {
                return Err("unresolved complex comparison".into());
            };
            return Ok(if equal { eq } else { format!("!{eq}") });
        }
        if x.ty.numeric() && y.ty.numeric() {
            if (x.ty.small() && y.ty.small()) || (x.ty == Ty::FLOAT && y.ty == Ty::FLOAT) {
                return Ok(format!("(({a}){symbol}({b}))"));
            }
            if x.ty.integer() && y.ty.integer() {
                let (a, b) = (self.as_int(x, Ty::INTEGER)?, self.as_int(y, Ty::INTEGER)?);
                // Emit the exact predicate. Reconstructing a three-way
                // result hides comparisons against a known small value.
                return Ok(match op {
                    Eq => format!("int_equal({a},{b})"),
                    Ne => format!("!int_equal({a},{b})"),
                    Lt => format!("int_less({a},{b})"),
                    Gt => format!("int_less({b},{a})"),
                    Le => format!("!int_less({b},{a})"),
                    Ge => format!("!int_less({a},{b})"),
                    _ => unreachable!(),
                });
            }
            let (int, float) = if x.ty == Ty::FLOAT { (y, a) } else { (x, b) };
            let cmp = if int.ty.small() {
                "word_float_cmp"
            } else {
                "int_float_cmp"
            };
            let cmp = format!("{cmp}({},{float})", int.code);
            let check = if x.ty == Ty::FLOAT {
                format!("0{symbol}{cmp}")
            } else {
                format!("{cmp}{symbol}0")
            };
            return Ok(format!("(isnan({float}) ? {} : ({check}))", op == Ne));
        }
        if x.ty.span() && y.ty == x.ty {
            return Ok(format!("(text_cmp({a},{b}){symbol}0)"));
        }
        if equality
            && x.ty != y.ty
            && (x.ty.numeric() || y.ty.numeric() || x.ty.span() || y.ty.span())
        {
            return Ok((!equal).to_string());
        }
        if (x.ty.span() || y.ty.span())
            && !equality
            && let Some(lhs) = left.exact_kind().and_then(imre_analysis::Kind::noncallable)
            && let Some(rhs) = right
                .exact_kind()
                .and_then(imre_analysis::Kind::noncallable)
        {
            return Ok(format!(
                r#"(fail(&IM_TypeError,"'{symbol}' not supported between instances of '{lhs}' and '{rhs}'"),false)"#
            ));
        }
        Err(format!(
            "unimplemented comparison of {left:?} and {right:?}"
        ))
    }
}
