use super::*;
use imre_analysis::Affix;

impl Emit<'_> {
    /// Bounds accept None and saturate to the native sequence domain.
    /// Scalar indexing has different overflow behavior.
    pub(super) fn bound(&self, input: Option<&View>, default: &str) -> ResultC<String> {
        let Some(input) = input else {
            return Ok(default.to_owned());
        };
        self.each(input,|v| {
            let s=&v.code;
            Ok(match self.layout(v.ty){
                Layout::None=>default.to_owned(),
                Layout::Integer=>format!("int_bound({s})"),
                Layout::Bool|Layout::Word=>s.clone(),
                Layout::Record(_)|Layout::Nullable(_)=>return Err("custom slice bound requires __index__".into()),
                _=>r#"(fail("TypeError","slice indices must be integers or None or have an __index__ method"),(word)0)"#.into()
            })
        })
    }

    pub(super) fn affix(
        &self,
        direction: Affix,
        receiver: &View,
        needle: &View,
        bounds: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        let start = self.bound(bounds.first(), "0")?;
        let end = self.bound(bounds.get(1), "INT64_MAX")?;
        let window = format!("window_{}", dst.code);
        writeln!(
            out,
            " text {window}=affix_window({},{start},{end});",
            receiver.code
        )
        .unwrap();
        self.needle(direction, &window, needle, false)
    }

    fn needle(
        &self,
        direction: Affix,
        window: &str,
        needle: &View,
        in_tuple: bool,
    ) -> ResultC<String> {
        self.each(needle, |value| {
            let suffix = direction == Affix::Suffix;
            let method = if suffix { "endswith" } else { "startswith" };
            let s = &value.code;
            let kind = match self.layout(value.ty) {
                Layout::Text => return Ok(format!("has_affix({window},{s},{suffix})")),
                Layout::Tuple(items) if !in_tuple => {
                    // Argument expressions are evaluated before the call, but
                    // type checks run only until the first successful match.
                    if items.is_empty() {
                        return Ok("false".to_owned());
                    }
                    let conditions = items
                        .iter()
                        .enumerate()
                        .map(|(i, &ty)| {
                            self.needle(
                                direction,
                                window,
                                &View::new(ty, format!("({s}).a{i}")),
                                true,
                            )
                        })
                        .collect::<ResultC<Vec<_>>>()?;
                    return Ok(format!("({})", conditions.join(" || ")));
                }
                Layout::Tuple(_) => "tuple",
                Layout::None => "NoneType",
                Layout::Word | Layout::Integer => "int",
                Layout::Bool => "bool",
                Layout::Float => "float",
                Layout::Argv | Layout::List(_) => "list",
                Layout::Set(_) => "set",
                Layout::Dict(..) => "dict",
                Layout::Range(_) => "range",
                unsupported => {
                    return Err(format!("unsupported {method} argument {unsupported:?}"));
                }
            };
            let msg = if in_tuple {
                format!("tuple for {method} must only contain str, not {kind}")
            } else {
                format!("{method} first arg must be str or a tuple of str, not {kind}")
            };
            Ok(format!(r#"(fail("TypeError","{msg}"),false)"#))
        })
    }
}
