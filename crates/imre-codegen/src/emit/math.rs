use super::*;
use imre_ir::native::Math;

impl Emit<'_> {
    pub(super) fn math(
        &self,
        op: Math,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        use Math::*;
        let name = op.name();
        let apply = |v: &View| {
            self.each(v, |x| {
                if x.ty.integer() {
                    match op {
                        Floor | Ceil => return self.as_int(x, dst.ty),
                        Log | Log2 | Log10 if x.ty == Ty::INTEGER => {
                            return Ok(format!("im_log_integer({},{name})", x.code));
                        }
                        Log | Log2 | Log10 => {
                            return Ok(format!("{name}(im_positive({}))", x.code));
                        }
                        _ => {}
                    }
                }
                let arg = self.as_float(x)?;
                Ok(match op {
                    Log | Log2 | Log10 => format!("{name}(im_log_input({arg}))"),
                    Sqrt | Exp | Lgamma | Acos => format!("im_{name}({arg})"),
                    Sin | Cos => format!("{name}(im_angle({arg}))"),
                    IsFinite | IsInf | IsNan | Fabs => format!("{name}({arg})"),
                    Ceil | Floor => {
                        let cast = if dst.ty == Ty::INTEGER {
                            "int_float"
                        } else {
                            "trunc64"
                        };
                        format!("{cast}({name}({arg}))")
                    }
                    Copysign => arg,
                })
            })
        };
        let first = apply(&args[0])?;
        let [_, second] = args else { return Ok(first) };
        // A conversion (or logarithm) may raise. C argument evaluation
        // order is unspecified, so sequence both before combining them.
        let a = format!("left_{}", dst.code);
        let b = format!("right_{}", dst.code);
        writeln!(out, " double {a}={first}; double {b}={};", apply(second)?).unwrap();
        Ok(match op {
            Copysign => format!("copysign({a},{b})"),
            Log => format!("true_div({a},{b})"),
            _ => return Err("invalid math signature".into()),
        })
    }
}
