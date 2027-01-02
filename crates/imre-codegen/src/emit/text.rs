use super::*;

impl Emit<'_> {
    pub(super) fn formatted(&self, mode: Presentation, x: &View) -> ResultC<String> {
        self.each(x, |x| {
            let s = &x.code;
            if let Some(k) = self.layout(x.ty).exact_kind()
                && k.is_class()
            {
                return self.class_text(k, x, mode);
            }
            let inner = if mode == Presentation::Ascii {
                mode
            } else {
                Presentation::Repr
            };
            let sequence = match *self.layout(x.ty) {
                Layout::List(item, _) => Some((item, "[", "]", "->", false)),
                Layout::Handle(imre_ir::native::Handle::Names) => {
                    Some((Ty::TEXT, "(", ")", ".", true))
                }
                _ => None,
            };
            if let Some((item, open, close, access, singleton)) = sequence {
                // Empty lists with no observed element require no dummy
                // representation. An initialized element is copied before
                // formatting, and a resizable length is read on every turn.
                if item == Ty::ERASED {
                    return Ok(r#"(text){"[]",2}"#.into());
                }
                let id = t(x.ty);
                let len = self.length(x)?;
                let element = t(item);
                let child = View::new(item, format!("child_{id}"));
                let part = self.formatted(inner, &child)?;
                let comma = if !singleton {
                    String::new()
                } else {
                    format!(r#" if (({len})==1) write_span(&w_{id},(text){{",",1}});"#)
                };
                return Ok(format!(
                    r#"({{ text_writer w_{id}={{0}};
 write_span(&w_{id},(text){{"{open}",1}});
 for (word i_{id}=0;i_{id}<({len});++i_{id}) {{
    {element} child_{id}=({s}){access}data[i_{id}];
    if (i_{id}) write_span(&w_{id},(text){{", ",2}});
    write_span(&w_{id},{part});
 }}
 {comma}
 write_span(&w_{id},(text){{"{close}",1}});
 (text){{w_{id}.data,w_{id}.used}}; }})"#
                ));
            }
            if let Layout::Tuple(items) = self.layout(x.ty) {
                // str(tuple) uses repr of each child, including strings.
                // ascii(tuple) applies the ASCII conversion recursively.
                let literal = |value: &str| {
                    View::new(
                        Ty::TEXT,
                        format!("(text){{{},{}}}", quoted(value), value.len()),
                    )
                };
                let mut parts = Vec::with_capacity(items.len() * 2 + 2);
                parts.push(literal("("));
                for (i, &ty) in items.iter().enumerate() {
                    if i > 0 {
                        parts.push(literal(", "));
                    }
                    let child = View::new(ty, format!("({s}).a{i}"));
                    parts.push(View::new(Ty::TEXT, self.formatted(inner, &child)?));
                }
                if items.len() == 1 {
                    parts.push(literal(","));
                }
                parts.push(literal(")"));
                return Ok(self.join_text(&parts));
            }
            Ok(match x.ty {
                _ if matches!(
                    self.layout(x.ty),
                    Layout::Target(imre_analysis::Kind::Ellipsis, _)
                ) =>
                {
                    "(text){\"Ellipsis\",8}".into()
                }
                _ if matches!(
                    self.layout(x.ty),
                    Layout::Target(imre_analysis::Kind::NotImplemented, _)
                ) =>
                {
                    "(text){\"NotImplemented\",14}".into()
                }
                Ty::NONE => "(text){\"None\",4}".into(),
                Ty::BOOL => format!("(({s}) ? (text){{\"True\",4}} : (text){{\"False\",5}})"),
                Ty::WORD => format!("word_text({s})"),
                Ty::FLOAT => format!("float_text({s})"),
                Ty::COMPLEX => format!("complex_text({s})"),
                Ty::INTEGER => format!("(fits({s}) ? word_text(({s}).w) : wide_decimal({s}))"),
                Ty::BYTES => format!("quote_bytes({s})"),
                Ty::EXCEPTION if matches!(mode, Presentation::Str | Presentation::Default) => {
                    format!("({s}).detail")
                }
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

    fn result_kind(&self, ty: Ty) -> ResultC<&str> {
        use imre_analysis::Kind;
        let layout = self.layout(ty);
        layout
            .exact_kind()
            .and_then(Kind::python_type)
            .and_then(|k| k.class_name(self.p.program))
            .ok_or_else(|| format!("unresolved result type {layout:?}"))
    }

    pub(super) fn require(&self, rule: Contract, input: &View) -> ResultC<String> {
        self.each(input, |x| self.require_arm(rule, x))
    }

    fn require_arm(&self, rule: Contract, x: &View) -> ResultC<String> {
        let s = &x.code;
        let invalid = |message: String, result: &str| -> ResultC<String> {
            Ok(format!(
                "(fail(&IM_TypeError,{}),{result})",
                quoted(&message)
            ))
        };
        match rule {
            Contract::Delimiter { end } => match x.ty {
                Ty::TEXT => Ok(s.clone()),
                Ty::NONE if end => Ok("(text){\"\\n\",1}".into()),
                Ty::NONE => Ok("(text){\" \",1}".into()),
                _ => {
                    let name = if end { "end" } else { "sep" };
                    let kind = self.result_kind(x.ty)?;
                    invalid(
                        format!("{name} must be None or a string, not {kind}"),
                        "(text){0}",
                    )
                }
            },
            Contract::Bool if x.ty == Ty::BOOL => Ok(s.clone()),
            Contract::Bool => {
                let kind = self.result_kind(x.ty)?;
                invalid(
                    format!("__bool__ should return bool, returned {kind}"),
                    "false",
                )
            }
            Contract::Length => {
                let value = match x.ty {
                    Ty::INTEGER => format!(
                        r#"(fits({s}) ? ({s}).w : (fail(&IM_OverflowError,"cannot fit 'int' into an index-sized integer"),(word)0))"#
                    ),
                    Ty::WORD | Ty::BOOL => format!("(word)({s})"),
                    _ => {
                        let kind = self.result_kind(x.ty)?;
                        return invalid(
                            format!("'{kind}' object cannot be interpreted as an integer"),
                            "(word)0",
                        );
                    }
                };
                Ok(format!(
                    r#"(({value})<0 ? (fail(&IM_ValueError,"__len__() should return >= 0"),(word)0) : {value})"#
                ))
            }
            Contract::Text(mode) if x.ty == Ty::TEXT => Ok(if mode == Presentation::Ascii {
                format!("ascii_repr({s})")
            } else {
                s.clone()
            }),
            Contract::Text(mode) => {
                let kind = self.result_kind(x.ty)?;
                let message = match mode {
                    Presentation::Default => format!("__format__ must return a str, not {kind}"),
                    Presentation::Repr | Presentation::Ascii => {
                        format!("__repr__ returned non-string (type {kind})")
                    }
                    Presentation::Str => format!("__str__ returned non-string (type {kind})"),
                };
                invalid(message, "(text){0}")
            }
        }
    }
}
