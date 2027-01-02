use super::*;

impl Emit<'_> {
    pub(super) fn length(&self, x: &View) -> ResultC<String> {
        Ok(match self.layout(x.ty) {
            Layout::List(_, Extent::Inline(n)) => format!("INT64_C({n})"),
            Layout::List(..) | Layout::Set(_) | Layout::Dict(..) => format!("({})->n", x.code),
            Layout::DictView { .. } => format!("({})->n", self.view_table(x)),
            Layout::Tuple(items) => format!("INT64_C({})", items.len()),
            Layout::Handle(imre_ir::native::Handle::Names) => format!("({}).n", x.code),
            Layout::Handle(
                imre_ir::native::Handle::Children(_) | imre_ir::native::Handle::Items(_),
            ) => {
                format!("im_children_len({})", x.code)
            }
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
                format!(r#"(fail(&IM_TypeError,"object of type '{name}' has no len()"),(word)0)"#)
            }
            _ => return Err(format!("unsupported length for {:?}", self.layout(x.ty))),
        })
    }

    pub(super) fn collection(
        &self,
        action: &Action,
        args: &[View],
        dst: &View,
        placement: Allocation,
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
                    Hint::WordRange | Hint::DenseRange => {
                        format!("range_count({s}.start,{s}.stop,{s}.step)")
                    }
                };
                let reserve = if *hint == Hint::DenseRange {
                    "dense_hint"
                } else {
                    "list_hint"
                };
                format!("new_{id}({reserve}((bits)({suggested}),sizeof(*{v}->data)))")
            }
            List | Set | Dict => {
                match self.layout(dst.ty) {
                    Layout::List(item, extent) => {
                        if placement != Allocation::Buffer {
                            match extent {
                                Extent::Inline(_) => {
                                    let alloc = if abi::pointer_free(&self.p.types, *item) {
                                        "atomic_heap"
                                    } else {
                                        "heap"
                                    };
                                    writeln!(out, " {v}=({id}){alloc}(sizeof(*{v}));").unwrap();
                                }
                                Extent::Resizable | Extent::Narrow(_) => {
                                    self.list_storage(dst, &args.len().to_string(), placement, out)?
                                }
                            }
                        }
                        for (i, x) in args.iter().enumerate() {
                            writeln!(out, " {v}->data[{i}]={};", self.convert(x, *item)?).unwrap();
                        }
                        if !matches!(extent, Extent::Inline(_)) {
                            writeln!(out, " {v}->n={};", args.len()).unwrap();
                        }
                    }
                    Layout::Set(k) => {
                        writeln!(out, " {v}=new_{id}();").unwrap();
                        for x in args {
                            writeln!(out, " insert_{id}({v},{});", self.convert(x, *k)?).unwrap();
                        }
                    }
                    Layout::Dict(k, a, _) => {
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
            Index(mode) | SetIndex(mode) => {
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
                    Layout::Handle(imre_ir::native::Handle::Names) if args.len() == 2 => self
                        .convert(
                            &View::new(
                                Ty::TEXT,
                                format!("im_name_at({s},{})", self.as_index(&args[1])?),
                            ),
                            dst.ty,
                        )?,
                    Layout::Handle(imre_ir::native::Handle::Items(_)) if args.len() == 2 => {
                        let at = self.as_index(&args[1])?;
                        let item =
                            self.sequence_item(src(), &format!("im_field_index({s},{at})"))?;
                        self.convert(&item, dst.ty)?
                    }
                    Layout::Handle(imre_ir::native::Handle::Children(c)) if args.len() == 2 => {
                        let ty = self
                            .p
                            .types
                            .lookup(&Layout::Handle(imre_ir::native::Handle::Family(*c)))
                            .ok_or("missing child layout")?;
                        let item =
                            View::new(ty, format!("im_child_at({s},{})", self.as_index(&args[1])?));
                        self.convert(&item, dst.ty)?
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
                            " default: fail(&IM_IndexError,\"tuple index out of range\"); }\n",
                        );
                        return Ok(());
                    }
                    Layout::List(elem, _) => {
                        let index = self.as_index(&args[1])?;
                        let at = format!("i_{v}");
                        let len = self.length(src())?;
                        use imre_layout::Bounds;
                        let position = match mode {
                            Bounds::Checked => format!("checked_index({index},{len})"),
                            Bounds::Forward => index,
                            Bounds::FromEnd => format!("({index})+{len}"),
                            Bounds::Either => format!("({index})<0?({index})+{len}:({index})"),
                        };
                        writeln!(out, " word {at}={position};").unwrap();
                        let address = format!("{s}->data[{at}]");
                        if let Some(value) = args.get(2) {
                            writeln!(out, " {address}={};", self.convert(value, *elem)?).unwrap();
                            "0".into()
                        } else {
                            self.convert(&View::new(*elem, address), dst.ty)?
                        }
                    }
                    Layout::Dict(k, val, _) => {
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
                            writeln!(out," word {loc}={lookup}; if ({loc}<0) fail(&IM_KeyError,\"missing key\");").unwrap();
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
            Unpack {
                arity: count,
                exact,
            } => {
                if !*exact {
                    let n = self.length(src())?;
                    let known = matches!(
                        self.layout(src().ty),
                        Layout::List(..) | Layout::Tuple(_) | Layout::Handle(_) | Layout::Argv
                    );
                    writeln!(out, " check_unpack({n},{count},{known});").unwrap();
                }
                self.convert(src(), dst.ty)?
            }
            Project(i) => {
                let s = &src().code;
                let x = match self.layout(src().ty) {
                    Layout::Tuple(parts) if *i as usize >= parts.len() => View::new(Ty::NONE, "0"),
                    Layout::Tuple(parts) | Layout::Slice(parts) => View::new(
                        *parts
                            .get(*i as usize)
                            .ok_or("tuple projection out of range")?,
                        format!("{s}.a{i}"),
                    ),
                    Layout::List(ty, _) => View::new(*ty, format!("{s}->data[{i}]")),
                    Layout::Text => View::new(Ty::TEXT, format!("text_at({s},{i})")),
                    Layout::Bytes => View::new(Ty::WORD, format!("byte_at({s},{i})")),
                    Layout::Argv => View::new(Ty::TEXT, format!("argument({i})")),
                    Layout::Handle(_) => self.sequence_item(src(), &i.to_string())?,
                    _ => return Err("unexpected projection".into()),
                };
                self.convert(&x, dst.ty)?
            }
            Iterator => return self.iterator(args, dst, out),
            Advance => self.advance(src().ty, &src().code),
            Delegate(channel) => return self.delegate(*channel, args, dst, out),
            CloseDelegate => {
                self.close_delegate(src(), out)?;
                "0".to_string()
            }
            Completion => {
                let Layout::Step { completion, .. } = self.layout(src().ty) else {
                    return Err("invalid completion".into());
                };
                let value = if *completion == Ty::NONE {
                    "0".to_string()
                } else {
                    format!("{}.done", src().code)
                };
                self.convert(&View::new(*completion, value), dst.ty)?
            }
            Ready => format!("{}.ready", src().code),
            Item => {
                let Layout::Step { item: ty, .. } = self.layout(src().ty) else {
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
            (Layout::Dict(key, val, _), Member::DictGet | Member::DictSetDefault, [q, ..]) => {
                let missing = View::new(Ty::NONE, "0");
                let default = params.get(1).unwrap_or(&missing);
                let fallback = self.convert(default, dst.ty)?;
                if *key == Ty::ERASED {
                    // No write exists. The key expression and default have
                    // still executed, and an unhashable key is not a miss.
                    if !matches!(
                        q.ty,
                        Ty::BOOL
                            | Ty::WORD
                            | Ty::INTEGER
                            | Ty::FLOAT
                            | Ty::TEXT
                            | Ty::BYTES
                            | Ty::NONE
                    ) {
                        return Err("unsupported empty dictionary key".into());
                    }
                    return Ok(fallback);
                }
                let index = format!("ix_{}", dst.code);
                let found = self.convert(
                    &View::new(*val, format!("{s}->entries[{index}].value")),
                    dst.ty,
                )?;
                if m == Member::DictGet {
                    let probe = self.probe(x, *key, q)?;
                    writeln!(out, " word {index}={probe};").unwrap();
                    return Ok(format!("({index}<0?({fallback}):({found}))"));
                }
                let q = self.convert(q, *key)?;
                let value = self.convert(default, *val)?;
                writeln!(out," bool new_{index}; word {index}=place_{id}({s},{q},&new_{index}); if(new_{index}) {s}->entries[{index}].value={value};").unwrap();
                return Ok(found);
            }
            (Layout::Dict(_, _, Order::Insertion), Member::View(_), []) => {
                if matches!(self.layout(dst.ty), Layout::DictView { identity: true, .. }) {
                    writeln!(out, " {}->table={s};", dst.code).unwrap();
                    return Ok(dst.code.clone());
                }
                return Ok(s.clone());
            }
            (Layout::List(item, _), Member::Extend, [arg]) => self.extend(x, arg, *item, out)?,
            (Layout::List(item, _), Member::Append, [arg]) => {
                writeln!(out, " append_{id}({s},{});", self.convert(arg, *item)?).unwrap();
            }
            (Layout::List(item, _), Member::Pop, [] | [_]) => {
                let at = if params.is_empty() {
                    "-1".into()
                } else {
                    self.as_index(&params[0])?
                };
                let popped = format!("pop_{}", dst.code);
                writeln!(out, " {} {popped}=pop_{id}({s},{at});", t(*item)).unwrap();
                return self.convert(&View::new(*item, popped), dst.ty);
            }
            (Layout::List(..), Member::Clear, []) => {
                writeln!(out, " {s}->data=NULL; {s}->capacity=0; {s}->n=0;").unwrap();
            }
            (Layout::Set(key), Member::Add, [arg]) => {
                writeln!(out, " insert_{id}({s},{});", self.convert(arg, *key)?).unwrap();
            }
            (Layout::Set(_) | Layout::Dict(..), Member::Clear, []) => {
                writeln!(out, " clear_{id}({s});").unwrap();
            }
            (Layout::List(..), Member::Copy, []) => return self.construct(args, dst, out),
            _ => return Err(format!("unsupported {m:?} on {:?}", self.layout(x.ty))),
        }
        Ok("0".into())
    }

    /// The view has no copy of the mapping or its entry storage. A
    /// separate wrapper exists only when two live views can be compared
    /// by identity. Iteration always resolves the current dense prefix.
    pub(super) fn view_table(&self, x: &View) -> String {
        match self.layout(x.ty) {
            Layout::DictView { identity: true, .. } => format!("({})->table", x.code),
            _ => x.code.clone(),
        }
    }

    pub(super) fn mapping_item(&self, x: &View, index: &str) -> ResultC<View> {
        use imre_analysis::ProjectionKind::*;
        let (table, which, item) = match self.layout(x.ty) {
            Layout::DictView {
                table,
                projection,
                item,
                ..
            } => (*table, *projection, *item),
            Layout::Dict(key, _, _) => (x.ty, Keys, *key),
            _ => return Err("expected mapping traversal".into()),
        };
        let Layout::Dict(key, value, Order::Insertion) = self.layout(table) else {
            return Err("mapping iteration requires ordered storage".into());
        };
        let pos = format!("({})->entries[{index}]", self.view_table(x));
        let k = View::new(*key, format!("{pos}.key"));
        let v = View::new(*value, format!("{pos}.value"));
        Ok(match which {
            Keys => k,
            Values => v,
            Items => {
                let Layout::Tuple(parts) = self.layout(item) else {
                    return Err("missing item product".into());
                };
                if parts.len() != 2 {
                    return Err("dictionary item needs a pair".into());
                }
                View::new(
                    item,
                    format!(
                        "({}){{.a0={},.a1={}}}",
                        t(item),
                        self.convert(&k, parts[0])?,
                        self.convert(&v, parts[1])?
                    ),
                )
            }
        })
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
            Layout::Tuple(parts) => {
                // Both operands are already evaluated. Preserve left-to-right
                // short circuiting and use each field's own physical type.
                let mut tests = Vec::with_capacity(parts.len());
                for (i, &ty) in parts.iter().enumerate() {
                    let item = View::new(ty, format!("({}).a{i}", container.code));
                    let eq = self.item_equal(&item, key)?;
                    tests.push(format!("({eq})"));
                }
                Ok(if tests.is_empty() {
                    "false".into()
                } else {
                    format!("({})", tests.join("||"))
                })
            }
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
                Ok(format!(r#"(fail(&IM_TypeError,"{message}"),false)"#))
            }
            Layout::DictView {
                table, projection, ..
            } => {
                use imre_analysis::ProjectionKind::*;
                let src = View::new(*table, self.view_table(container));
                let Layout::Dict(k, v, Order::Insertion) = self.layout(*table) else {
                    return Err("invalid mapping view".into());
                };
                if *k == Ty::ERASED && matches!(projection, Values) {
                    return Ok("false".into());
                }
                match projection {
                    Keys => self.contains(key, &src),
                    Values => {
                        let item = self.mapping_item(container, "pos")?;
                        let equal = self.compare(Compare::Eq, &item, key)?;
                        let n = self.length(container)?;
                        Ok(format!(
                            "({{ bool hit=false; for(word pos=0;pos<{n};++pos) if({equal}) {{ hit=true;break; }} hit; }})"
                        ))
                    }
                    Items => {
                        let Layout::Tuple(parts) = self.layout(key.ty) else {
                            return Ok("false".into());
                        };
                        let [a, b] = parts.as_slice() else {
                            return Ok("false".into());
                        };
                        let find =
                            self.probe(&src, *k, &View::new(*a, format!("({}).a0", key.code)))?;
                        if *k == Ty::ERASED {
                            return Ok(format!("(({find})>=0)"));
                        }
                        let value = View::new(*v, format!("({})->entries[pos].value", src.code));
                        let query = View::new(*b, format!("({}).a1", key.code));
                        let eq = self.compare(Compare::Eq, &value, &query)?;
                        Ok(format!("({{word pos={find}; pos>=0 && ({eq});}})"))
                    }
                }
            }
            Layout::Dict(k, _, _) | Layout::Set(k) => {
                Ok(format!("({}>=0)", self.probe(container, *k, key)?))
            }
            _ => Err(format!(
                "unsupported membership test on {:?}",
                self.layout(container.ty)
            )),
        }
    }
}
