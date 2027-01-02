use super::*;

impl Emit<'_> {
    pub(super) fn length(&self, x: &View) -> ResultC<String> {
        Ok(match self.layout(x.ty) {
            Layout::List(_) | Layout::Set(_) | Layout::Dict(..) => format!("({})->n", x.code),
            Layout::Tuple(items) => format!("INT64_C({})", items.len()),
            Layout::Argv => "((word)im_argc)".into(),
            Layout::Range(n) => {
                let f = if *n == Ty::WORD {
                    "range_length"
                } else {
                    "int_range_length"
                };
                let s = &x.code;
                format!("{f}(({s}).start,({s}).stop,({s}).step)")
            }
            Layout::Text => format!("text_len({})", x.code),
            Layout::Bytes => format!("({}).n", x.code),
            other
                if let Some(name) = other
                    .exact_kind()
                    .and_then(imre_analysis::Kind::noncallable) =>
            {
                format!(r#"(fail("TypeError","object of type '{name}' has no len()"),(word)0)"#)
            }
            _ => return Err(format!("unsupported length for {:?}", self.layout(x.ty))),
        })
    }

    pub(super) fn collection(
        &self,
        action: &Action,
        args: &[View],
        dst: &View,
        buffered: bool,
        out: &mut String,
    ) -> ResultC<()> {
        let v = &dst.code;
        let id = t(dst.ty);
        let src = || &args[0];
        use Action::*;
        let expr = match action {
            Tuple => {
                let Layout::Tuple(parts) = self.layout(dst.ty) else {
                    return Err("invalid tuple type".into());
                };
                let values = args
                    .iter()
                    .zip(parts)
                    .map(|(arg, &ty)| self.convert(arg, ty))
                    .collect::<ResultC<Vec<_>>>()?;
                if values.is_empty() {
                    format!("({id}){{0}}")
                } else {
                    format!("({id}){{{}}}", values.join(","))
                }
            }
            ListBuilder(hint) => {
                let s = &src().code;
                let suggested = match hint {
                    Hint::None => "0".to_string(),
                    Hint::Length => self.length(src())?,
                    Hint::WordRange => format!("range_count({s}.start,{s}.stop,{s}.step)"),
                };
                format!("new_{id}(list_hint((bits)({suggested}),sizeof(*{v}->data)))")
            }
            List | Set | Dict => {
                match self.layout(dst.ty) {
                    Layout::List(item) => {
                        if !buffered {
                            writeln!(out, " {v}=new_{id}({});", args.len()).unwrap();
                        }
                        for (i, x) in args.iter().enumerate() {
                            writeln!(out, " {v}->data[{i}]={};", self.convert(x, *item)?).unwrap();
                        }
                        writeln!(out, " {v}->n={};", args.len()).unwrap();
                    }
                    Layout::Set(k) => {
                        writeln!(out, " {v}=new_{id}();").unwrap();
                        for x in args {
                            writeln!(out, " insert_{id}({v},{});", self.convert(x, *k)?).unwrap();
                        }
                    }
                    Layout::Dict(k, a) => {
                        writeln!(out, " {v}=new_{id}();").unwrap();
                        for pair in args.as_chunks::<2>().0 {
                            writeln!(
                                out,
                                " insert_{id}({v},{},{});",
                                self.convert(&pair[0], *k)?,
                                self.convert(&pair[1], *a)?
                            )
                            .unwrap();
                        }
                    }
                    _ => return Err("unknown collection literal layout".into()),
                }
                return Ok(());
            }
            Index | SetIndex => {
                let s = &src().code;
                match self.layout(src().ty) {
                    Layout::Bytes if args.len() == 2 => {
                        let item = View::new(
                            Ty::WORD,
                            format!("byte_at({s},{})", self.as_index(&args[1])?),
                        );
                        self.convert(&item, dst.ty)?
                    }
                    Layout::Text if args.len() == 2 => {
                        format!("text_at({s},{})", self.as_index(&args[1])?)
                    }
                    Layout::Argv if args.len() == 2 => {
                        format!("argument({})", self.as_index(&args[1])?)
                    }
                    Layout::Tuple(parts) if args.len() == 2 => {
                        let index = self.as_index(&args[1])?;
                        writeln!(
                            out,
                            " word i_{v}={index}; if(i_{v}<0) i_{v}+={}; switch(i_{v}) {{",
                            parts.len()
                        )
                        .unwrap();
                        {
                            for (i, &part) in parts.iter().enumerate() {
                                let arm =
                                    self.convert(&View::new(part, format!("{s}.a{i}")), dst.ty)?;
                                writeln!(out, " case {i}: {v}={arm}; break;").unwrap();
                            }
                        }
                        out.push_str(
                            " default: fail(\"IndexError\",\"tuple index out of range\"); }\n",
                        );
                        return Ok(());
                    }
                    Layout::List(elem) => {
                        let index = self.as_index(&args[1])?;
                        let at = format!("i_{v}");
                        writeln!(out, " word {at}=checked_index({index},{s}->n);").unwrap();
                        let address = format!("{s}->data[{at}]");
                        if let Some(value) = args.get(2) {
                            writeln!(out, " {address}={};", self.convert(value, *elem)?).unwrap();
                            "0".into()
                        } else {
                            self.convert(&View::new(*elem, address), dst.ty)?
                        }
                    }
                    Layout::Dict(k, val) => {
                        let tab = t(src().ty);
                        if let Some(value) = args.get(2) {
                            let key = self.convert(&args[1], *k)?;
                            writeln!(
                                out,
                                " insert_{tab}({s},{key},{});",
                                self.convert(value, *val)?
                            )
                            .unwrap();
                            "0".into()
                        } else {
                            let loc = format!("ix_{v}");
                            let lookup = self.probe(src(), *k, &args[1])?;
                            writeln!(out," word {loc}={lookup}; if ({loc}<0) fail(\"KeyError\",\"missing key\");").unwrap();
                            self.convert(
                                &View::new(*val, format!("{s}->entries[{loc}].value")),
                                dst.ty,
                            )?
                        }
                    }
                    _ => {
                        return Err(format!(
                            "unsupported subscript on {:?}",
                            self.layout(src().ty)
                        ));
                    }
                }
            }
            Unpack(count) => {
                let n = self.length(src())?;
                writeln!(
                    out,
                    " if ({n}!={count}) fail(\"ValueError\",\"unpack count mismatch\");"
                )
                .unwrap();
                self.convert(src(), dst.ty)?
            }
            Project(i) => {
                let s = &src().code;
                let x = match self.layout(src().ty) {
                    Layout::Tuple(parts) | Layout::Slice(parts) => View::new(
                        *parts
                            .get(*i as usize)
                            .ok_or("tuple projection out of range")?,
                        format!("{s}.a{i}"),
                    ),
                    Layout::List(ty) => View::new(*ty, format!("{s}->data[{i}]")),
                    _ => return Err("unexpected projection".into()),
                };
                self.convert(&x, dst.ty)?
            }
            Iterator => return self.iterator(args, dst, out),
            Advance => format!("advance_{}({})", t(src().ty), src().code),
            Ready => format!("{}.ready", src().code),
            Item => {
                let Layout::Step(ty) = self.layout(src().ty) else {
                    return Err("invalid item".into());
                };
                self.convert(&View::new(*ty, format!("{}.item", src().code)), dst.ty)?
            }
            _ => unreachable!(),
        };
        writeln!(out, " {v}={expr};").unwrap();
        Ok(())
    }
}

impl Emit<'_> {
    pub(super) fn member(
        &self,
        m: Member,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        let x = &args[0];
        let id = t(x.ty);
        let s = &x.code;
        let params = &args[1..];
        match (self.layout(x.ty), m, params) {
            (
                Layout::Target(_, Ty::TEXT | Ty::BYTES),
                Member::Affix(direction),
                [needle, bounds @ ..],
            ) => {
                return self.affix(direction, x, needle, bounds, dst, out);
            }
            (Layout::List(item), Member::Extend, [arg]) => self.extend(x, arg, *item, out)?,
            (Layout::List(item), Member::Append, [arg]) => {
                writeln!(out, " append_{id}({s},{});", self.convert(arg, *item)?).unwrap();
            }
            (Layout::List(item), Member::Pop, [] | [_]) => {
                let at = if params.is_empty() {
                    "-1".into()
                } else {
                    self.as_index(&params[0])?
                };
                let popped = format!("pop_{}", dst.code);
                writeln!(out, " {} {popped}=pop_{id}({s},{at});", t(*item)).unwrap();
                return self.convert(&View::new(*item, popped), dst.ty);
            }
            (Layout::List(_), Member::Clear, []) => {
                writeln!(out, " {s}->data=NULL; {s}->capacity=0; {s}->n=0;").unwrap();
            }
            (Layout::Set(key), Member::Add, [arg]) => {
                writeln!(out, " insert_{id}({s},{});", self.convert(arg, *key)?).unwrap();
            }
            (Layout::Set(_) | Layout::Dict(..), Member::Clear, []) => {
                writeln!(out, " clear_{id}({s});").unwrap();
            }
            (Layout::List(_), Member::Copy, []) => return self.construct(args, dst, out),
            _ => return Err(format!("unsupported {m:?} on {:?}", self.layout(x.ty))),
        }
        Ok("0".into())
    }

    fn probe(&self, container: &View, stored: Ty, query: &View) -> ResultC<String> {
        self.each(query, |q| {
            let x = &q.code;
            let find = |arg: &str| format!("find_{}({},{arg})", t(container.ty), container.code);
            let guarded = |test: String, arg: &str| format!("(({test})?{}:-1)", find(arg));
            let plan = stored.probe(q.ty).ok_or_else(|| {
                format!(
                    "unsupported table query {:?} for {:?}",
                    self.layout(q.ty),
                    self.layout(stored)
                )
            })?;
            Ok(match plan {
                Probe::Direct => find(x),
                Probe::Miss => "-1".into(),
                Probe::Promote => find(&self.as_int(q, stored)?),
                Probe::Word => guarded(format!("!({x}).z"), &format!("({x}).w")),
                Probe::Boolean => match q.ty {
                    Ty::INTEGER => {
                        guarded(format!("!({x}).z && (bits)({x}).w<=1"), &format!("({x}).w"))
                    }
                    Ty::FLOAT => guarded(format!("({x})==0.0 || ({x})==1.0"), x),
                    _ => guarded(format!("(bits)({x})<=1"), x),
                },
                Probe::IntegralFloat if stored == Ty::INTEGER => guarded(
                    format!("isfinite({x}) && trunc({x})==({x})"),
                    &format!("int_float({x})"),
                ),
                Probe::IntegralFloat => guarded(
                    format!("-0x1p63<=({x}) && ({x})<0x1p63 && trunc({x})==({x})"),
                    &format!("(word)({x})"),
                ),
            })
        })
    }

    pub(super) fn contains(&self, key: &View, container: &View) -> ResultC<String> {
        match self.layout(container.ty) {
            Layout::Text | Layout::Bytes if key.ty == container.ty => {
                Ok(format!("span_contains({},{})", container.code, key.code))
            }
            Layout::Bytes if key.ty.integer() => {
                let byte = if key.ty == Ty::INTEGER {
                    format!("int_bound({})", key.code)
                } else {
                    key.code.clone()
                };
                Ok(format!("contains_byte({},{byte})", container.code))
            }
            Layout::Bytes | Layout::Text => {
                let kind = self
                    .layout(key.ty)
                    .exact_kind()
                    .and_then(imre_analysis::Kind::noncallable)
                    .ok_or("unsupported containment needle")?;
                let message = if container.ty == Ty::BYTES {
                    format!("a bytes-like object is required, not '{kind}'")
                } else {
                    format!("'in <string>' requires string as left operand, not {kind}")
                };
                Ok(format!(r#"(fail("TypeError","{message}"),false)"#))
            }
            Layout::Dict(k, _) | Layout::Set(k) => {
                Ok(format!("({}>=0)", self.probe(container, *k, key)?))
            }
            _ => Err(format!(
                "unsupported membership test on {:?}",
                self.layout(container.ty)
            )),
        }
    }
}
