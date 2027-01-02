//! Typed rendering of one pre-parsed format field. No format string from
//! the Python program is interpreted by the C library.
use super::*;

impl Emit<'_> {
    pub(super) fn render(&self, f: RenderSpec, x: &View) -> ResultC<String> {
        let c = f.code;
        let options = format!(
            "(im_field){{{},{},{},{},{},{},{}}}",
            f.width,
            f.precision.map_or(-1, i64::from),
            f.alternate,
            f.zero,
            f.left,
            f.plus,
            f.blank
        );
        self.each(x, |v| {
            let s = &v.code;
            let word = matches!(v.ty, Ty::WORD | Ty::BOOL);
            let wide = v.ty == Ty::INTEGER;
            let real = word || wide || v.ty == Ty::FLOAT;
            Ok(match c {
                's' if v.ty == Ty::TEXT => format!("im_render_text({s},{options})"),
                's' => return Err("text adjustment requires a converted string".into()),
                'c' if v.ty == Ty::TEXT => format!("im_render_char({s},{options})"),
                'c' if word || wide => {
                    let n = if wide {
                        format!("int_bound({s})")
                    } else {
                        s.clone()
                    };
                    let chr = format!("im_codepoint({n})");
                    if f.width > 1 {
                        format!("im_render_char({chr},{options})")
                    } else {
                        chr
                    }
                }
                'd' | 'i' | 'u' if v.ty == Ty::FLOAT => {
                    format!("im_render_integral_double({s},'{c}',{options})")
                }
                'd' | 'i' | 'u' | 'x' | 'X' | 'o' if word => {
                    format!("im_render_word({s},'{c}',{options})")
                }
                'd' | 'i' | 'u' | 'x' | 'X' | 'o' if wide => {
                    format!("im_render_integer({s},'{c}',{options})")
                }
                'e' | 'E' | 'g' | 'G' | 'f' | 'F' if real => {
                    // Float sign, finite digits and rounding use the C locale.
                    let mut spec = String::from("%");
                    for (flag, enabled) in [
                        ('#', f.alternate),
                        ('0', f.zero),
                        ('-', f.left),
                        ('+', f.plus),
                        (' ', f.blank),
                    ] {
                        if enabled {
                            spec.push(flag)
                        }
                    }
                    if f.width != 0 {
                        write!(spec, "{}", f.width).unwrap();
                    }
                    if let Some(p) = f.precision {
                        write!(spec, ".{p}").unwrap();
                    }
                    spec.push(c);
                    format!(
                        "im_render_float({},{},'{c}',{options})",
                        self.as_float(v)?,
                        quoted(&spec)
                    )
                }
                _ => self.class_of(v, |kind, _| {
                    if let imre_analysis::Kind::Class(k) = kind
                        && ["__index__", "__int__", "__float__"].iter().any(|n| {
                            self.p.analysis.special(self.p.program, k, n)
                                != imre_analysis::Resolution::Absent
                        })
                    {
                        return Err("percent conversion requires a numeric hook".into());
                    }
                    let name = kind
                        .class_name(self.p.program)
                        .ok_or("missing format operand class")?;
                    let message = match c {
                        'c' => format!("%c requires an int or a unicode character, not {name}"),
                        'i' | 'd' | 'u' => {
                            format!("%{c} format: a real number is required, not {name}")
                        }
                        'x' | 'X' | 'o' => {
                            format!("%{c} format: an integer is required, not {name}")
                        }
                        _ => format!("must be real number, not {name}"),
                    };
                    Ok(format!(
                        "(fail(&IM_TypeError,{}),(text){{0}})",
                        quoted(&message)
                    ))
                })?,
            })
        })
    }
}
