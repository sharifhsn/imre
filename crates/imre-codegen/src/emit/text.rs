use super::*;

impl Emit<'_> {
    pub(super) fn formatted(&self, mode: Presentation, x: &View) -> ResultC<String> {
        self.each(x, |x| {
            let s = &x.code;
            Ok(match x.ty {
                Ty::NONE => "(text){\"None\",4}".into(),
                Ty::BOOL => format!("(({s}) ? (text){{\"True\",4}} : (text){{\"False\",5}})"),
                Ty::WORD => format!("word_text({s})"),
                Ty::FLOAT => format!("float_text({s})"),
                Ty::INTEGER => format!("(fits({s}) ? word_text(({s}).w) : wide_decimal({s}))"),
                Ty::TEXT => match mode {
                    Presentation::Str | Presentation::Default => s.clone(),
                    Presentation::Repr | Presentation::Ascii => {
                        format!("quote_text({s},{})", mode == Presentation::Ascii)
                    }
                },
                _ => {
                    return Err(format!(
                        "no {mode:?} formatting for {:?}",
                        self.layout(x.ty)
                    ));
                }
            })
        })
    }

    pub(super) fn join_text(&self, args: &[View]) -> String {
        if args.is_empty() {
            return "(text){\"\",0}".into();
        }
        let parts = args
            .iter()
            .map(|x| x.code.as_str())
            .collect::<Vec<_>>()
            .join(",");
        format!("join_text({},(text[]){{{parts}}})", args.len())
    }
}
