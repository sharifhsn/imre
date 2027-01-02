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
            _ => return Err(format!("unsupported length for {:?}", self.layout(x.ty))),
        })
    }

    pub(super) fn iterator(&self, source: &View, dst: &View, out: &mut String) -> ResultC<String> {
        let Layout::Iterator { source: ty, .. } = self.layout(dst.ty) else {
            return Err("expected an iterator".into());
        };
        let v = &dst.code;
        let src = self.convert(source, *ty)?;
        writeln!(out, " {v}->source={src};").unwrap();
        Ok(v.clone())
    }

    fn advance(&self, cursor: &View, dst: &View, out: &mut String) -> ResultC<()> {
        let Layout::Iterator { source, item } = self.layout(cursor.ty) else {
            return Err("advance requires a cursor".into());
        };
        let v = &dst.code;
        let i = &cursor.code;
        let s = format!("{i}->source");
        writeln!(out, " {v}=({}){{0}};", t(dst.ty)).unwrap();
        match self.layout(*source) {
            Layout::Range(number) => {
                let ready = self.truth(&View::new(*source, &s))?;
                let next = self.convert(&View::new(*number, format!("{s}.start")), *item)?;
                writeln!(out, " if ({ready}) {{ {v}.ready=true; {v}.item={next};").unwrap();
                if *number == Ty::WORD {
                    // An overflowing induction reaches or crosses every
                    // representable stop in this direction. Never wrap back.
                    writeln!(out," if (__builtin_add_overflow({s}.start,{s}.step,&{s}.start)) {s}.start={s}.stop;").unwrap();
                } else {
                    writeln!(out, " {s}.start=int_add({s}.start,{s}.step);").unwrap();
                }
                out.push_str(" }\n");
            }
            Layout::List(elem) => {
                let next =
                    self.convert(&View::new(*elem, format!("{s}->data[{i}->index]")), *item)?;
                writeln!(out," if ({s} && {i}->index<{s}->n) {{ {v}.ready=true; {v}.item={next}; {i}->index++; }} else {s}=NULL;").unwrap();
            }
            Layout::Text => {
                let next = self.convert(
                    &View::new(Ty::TEXT, format!("text_next({s},&{i}->index)")),
                    *item,
                )?;
                writeln!(
                    out,
                    " if ({i}->index<{s}.n) {{ {v}.ready=true; {v}.item={next}; }}"
                )
                .unwrap();
            }
            Layout::Argv => {
                writeln!(out," if ({i}->index<im_argc) {{ {v}.ready=true; {v}.item=argument({i}->index++); }}").unwrap();
            }
            _ => return Err(format!("no iterator for {:?}", self.layout(*source))),
        }
        Ok(())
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
                        let key = self.convert(&args[1], *k)?;
                        let tab = t(src().ty);
                        if let Some(value) = args.get(2) {
                            writeln!(
                                out,
                                " insert_{tab}({s},{key},{});",
                                self.convert(value, *val)?
                            )
                            .unwrap();
                            "0".into()
                        } else {
                            let loc = format!("ix_{v}");
                            writeln!(out," word {loc}=find_{tab}({s},{key}); if ({loc}<0) fail(\"KeyError\",\"missing key\");").unwrap();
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
                    Layout::Tuple(parts) => View::new(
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
            Iterator => self.iterator(args.last().unwrap(), dst, out)?,
            Advance => return self.advance(src(), dst, out),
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
    pub(super) fn construct(&self, args: &[View], dst: &View, out: &mut String) -> ResultC<String> {
        let v = &dst.code;
        let id = t(dst.ty);
        match (self.layout(dst.ty), args) {
            (Layout::List(_), []) => Ok(format!("new_{id}(0)")),
            (Layout::Dict(..) | Layout::Set(_), []) => Ok(format!("new_{id}()")),
            (Layout::List(elem), [x]) => {
                let s = &x.code;
                match self.layout(x.ty) {
                    Layout::Range(n) => {
                        let local = format!("r_{v}");
                        let value =
                            self.convert(&View::new(*n, format!("{local}.start")), *elem)?;
                        let count = self.length(x)?;
                        writeln!(
                            out,
                            " word count_{v}={count}; {v}=new_{id}(count_{v}); {} {local}={s};",
                            t(x.ty)
                        )
                        .unwrap();
                        writeln!(out," {v}->n=count_{v}; for(word i=0;i<count_{v};i++) {{ {v}->data[i]={value};").unwrap();
                        if *n == Ty::WORD {
                            // Every consumed index fits. The unused final step
                            // may cross either signed boundary.
                            writeln!(out, " {local}.start=add64({local}.start,{local}.step);")
                                .unwrap();
                        } else {
                            writeln!(
                                out,
                                " if(i+1<{v}->n) {local}.start=int_add({local}.start,{local}.step);"
                            )
                            .unwrap();
                        }
                        out.push_str(" }\n");
                    }
                    Layout::List(a) => {
                        let value = self.convert(&View::new(*a, format!("{s}->data[i]")), *elem)?;
                        writeln!(out," {v}=new_{id}({s}->n); {v}->n={s}->n; for (word i=0;i<{s}->n;i++) {v}->data[i]={value};").unwrap();
                    }
                    _ => return Err("unsupported input to list".into()),
                }
                Ok(v.clone())
            }
            _ => Err("unsupported collection construction".into()),
        }
    }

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

    pub(super) fn contains(&self, key: &View, container: &View) -> ResultC<String> {
        match self.layout(container.ty) {
            Layout::Dict(k, _) | Layout::Set(k) => Ok(format!(
                "(find_{}({},{})>=0)",
                t(container.ty),
                container.code,
                self.convert(key, *k)?
            )),
            _ => Err(format!(
                "unsupported membership test on {:?}",
                self.layout(container.ty)
            )),
        }
    }
}
