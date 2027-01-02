use super::*;
use imre_analysis::SpanMethod;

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
                _=>r#"(fail(&IM_TypeError,"slice indices must be integers or None or have an __index__ method"),(word)0)"#.into()
            })
        })
    }

    pub(super) fn affix(
        &self,
        direction: SpanMethod,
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
            " text {window}={}({},{start},{end});",
            if direction.binary {
                "byte_window"
            } else {
                "affix_window"
            },
            receiver.code
        )
        .unwrap();
        self.needle(direction, &window, needle, false)
    }

    fn needle(
        &self,
        direction: SpanMethod,
        window: &str,
        needle: &View,
        in_tuple: bool,
    ) -> ResultC<String> {
        self.each(needle, |value| {
            let suffix = direction.op == imre_analysis::SpanOp::EndsWith;
            let method = if suffix { "endswith" } else { "startswith" };
            let s = &value.code;
            let kind = match self.layout(value.ty) {
                _ if value.ty == Ty::span_receiver(direction) => {
                    return Ok(format!("has_affix({window},{s},{suffix})"));
                }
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
                other => other
                    .exact_kind()
                    .and_then(imre_analysis::Kind::noncallable)
                    .ok_or_else(|| format!("unsupported {method} argument {other:?}"))?,
            };
            let msg = if direction.binary && in_tuple {
                format!("a bytes-like object is required, not '{kind}'")
            } else if direction.binary {
                format!("{method} first arg must be bytes or a tuple of bytes, not {kind}")
            } else if in_tuple {
                format!("tuple for {method} must only contain str, not {kind}")
            } else {
                format!("{method} first arg must be str or a tuple of str, not {kind}")
            };
            Ok(format!(r#"(fail(&IM_TypeError,"{msg}"),false)"#))
        })
    }
}

impl Emit<'_> {
    pub(super) fn slice_value(&self, args: &[View], ty: Ty) -> ResultC<String> {
        let Layout::Slice(fields) = self.layout(ty) else {
            return Err("slice result layout".into());
        };
        let inputs = slice_fields(args).ok_or("slice constructor arity")?;
        let none = View::new(Ty::NONE, "0");
        let values = inputs
            .into_iter()
            .zip(fields)
            .map(|(input, &target)| self.convert(input.unwrap_or(&none), target))
            .collect::<ResultC<Vec<_>>>()?;
        Ok(format!("({}){{{}}}", t(ty), values.join(",")))
    }

    pub(super) fn section(
        &self,
        how: &imre_analysis::Section,
        args: &[View],
        dst: &View,
        placement: Allocation,
        out: &mut String,
    ) -> ResultC<()> {
        use imre_analysis::Section;
        let (src, key) = (&args[0], &args[1]);
        let (x, y) = (&src.code, &dst.code);
        let Layout::Slice(fields) = self.layout(key.ty) else {
            return Err("missing slice descriptor".into());
        };
        if let Section::Tuple(indices) = how {
            let (Layout::Tuple(items), Layout::Tuple(target)) =
                (self.layout(src.ty), self.layout(dst.ty))
            else {
                return Err("invalid tuple slice".into());
            };
            writeln!(out, " {y}=({}){{0}};", t(dst.ty)).unwrap();
            for (j, (&index, &target)) in indices.iter().zip(target).enumerate() {
                let field = View::new(items[index as usize], format!("{x}.a{index}"));
                writeln!(out, " {y}.a{j}={};", self.convert(&field, target)?).unwrap();
            }
            return Ok(());
        }
        if *how == Section::InvalidStep {
            out.push_str(" fail(&IM_ValueError,\"slice step cannot be zero\");\n");
            return Ok(());
        }
        // Validate step before start or stop, after evaluation of all raw
        // operands. Each expression names an SSA temporary or a field of one.
        let value = |i: usize, default: &str| {
            self.bound(
                Some(&View::new(fields[i], format!("{}.a{i}", key.code))),
                default,
            )
        };
        let step = value(2, "1")?;
        let lo = value(0, "(stride<0 ? INT64_MAX : 0)")?;
        let hi = value(1, "(stride<0 ? INT64_MIN : INT64_MAX)")?;
        writeln!(
            out,
            " {{ word stride=slice_stride({step}); word lo={lo}; word hi={hi};"
        )
        .unwrap();
        if let Section::Span { contiguous } = how {
            let name = if src.ty == Ty::BYTES { "bytes" } else { "text" };
            if *contiguous {
                writeln!(out, " {y}={name}_contiguous({x},lo,hi); }}").unwrap();
            } else {
                writeln!(out, " {y}={name}_section({x},lo,hi,stride); }}").unwrap();
            }
            return Ok(());
        }
        writeln!(
            out,
            " section part=section_of({},lo,hi,stride);",
            self.length(src)?
        )
        .unwrap();
        match how {
            Section::List | Section::Arguments => self.read_section(src, dst, placement, out)?,
            Section::Delete => {
                writeln!(out," delete_items({x}->data,sizeof(*{x}->data),{x}->n,part); {x}->n-=part.count; {y}=0;").unwrap();
            }
            Section::Replace => {
                self.replace_section(src, &args[2], out)?;
                writeln!(out, " {y}=0;").unwrap();
            }
            _ => unreachable!(),
        }
        out.push_str(" }\n");
        Ok(())
    }

    fn read_section(
        &self,
        src: &View,
        dst: &View,
        placement: Allocation,
        out: &mut String,
    ) -> ResultC<()> {
        let Layout::List(to, dest) = self.layout(dst.ty) else {
            return Err("expected list slice".into());
        };
        let (x, y) = (&src.code, &dst.code);
        self.list_storage(dst, "part.count", placement, out)?;
        writeln!(out, " {y}->n=part.count;").unwrap();
        let element = match self.layout(src.ty) {
            Layout::Argv => View::new(Ty::TEXT, "argument(section_offset(part,i))"),
            Layout::List(from, source) => {
                if from == to && source.word_storage() == dest.word_storage() {
                    writeln!(out," if(part.stride==1) {{ if(part.count) memcpy({y}->data,{x}->data+part.first,(size_t)part.count*sizeof(*{y}->data)); }} else").unwrap();
                } else if *from == Ty::ERASED {
                    writeln!(
                        out,
                        " if(part.count) fail(&IM_RuntimeError,\"missing slice element\");"
                    )
                    .unwrap();
                    return Ok(());
                }
                View::new(*from, format!("{x}->data[section_offset(part,i)]"))
            }
            _ => return Err("invalid list slice input".into()),
        };
        writeln!(
            out,
            " for (word i=0; i<part.count; ++i) {y}->data[i]={};",
            self.convert(&element, *to)?
        )
        .unwrap();
        Ok(())
    }

    fn replace_section(&self, src: &View, values: &View, out: &mut String) -> ResultC<()> {
        let x = &src.code;
        let id = t(src.ty);
        writeln!(out, " {id} replacement;").unwrap();
        if src.ty == values.ty {
            // Preserve self-assignment without charging disjoint lists for
            // a second array. All mutations of a list share its header.
            writeln!(out, " replacement={}; if(replacement=={x}) {{", values.code).unwrap();
            writeln!(out," replacement=new_{id}({x}->n); replacement->n={x}->n; if({x}->n) memcpy(replacement->data,{x}->data,(size_t){x}->n*sizeof(*{x}->data)); }}").unwrap();
        } else if matches!(self.layout(values.ty),Layout::List(item,_) if *item==Ty::ERASED) {
            writeln!(out," if({}) fail(&IM_RuntimeError,\"missing replacement payload\"); replacement=new_{id}(0);",self.length(values)?).unwrap();
        } else {
            self.construct(
                std::slice::from_ref(values),
                &View::new(src.ty, "replacement"),
                out,
            )?;
        }
        writeln!(
            out,
            " word total=replacement_length({x}->n,part,replacement->n); reserve_{id}({x},total);"
        )
        .unwrap();
        writeln!(out," replace_items({x}->data,sizeof(*{x}->data),{x}->n,part,replacement->data,replacement->n); {x}->n=total;").unwrap();
        Ok(())
    }
}
