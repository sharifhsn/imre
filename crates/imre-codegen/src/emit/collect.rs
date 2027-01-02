//! Materialize built-in sequences from a typed input. One traversal
//! supplies several consumers. Fixed-size sources fill storage directly.
//! Stateful iterators advance one item at a time, including on error.
use super::*;

impl Emit<'_> {
    /// A fixed count is valid here only for sources which cannot invoke
    /// user code between the length query and the final element access.
    pub(super) fn fixed_count(&self, x: &View) -> ResultC<Option<String>> {
        match self.layout(x.ty) {
            Layout::Range(_)
            | Layout::List(..)
            | Layout::Set(_)
            | Layout::Dict(..)
            | Layout::DictView { .. }
            | Layout::Tuple(_)
            | Layout::Bytes
            | Layout::Handle(
                imre_ir::native::Handle::Names
                | imre_ir::native::Handle::Children(_)
                | imre_ir::native::Handle::Items(_),
            )
            | Layout::Argv => self.length(x).map(Some),
            _ => Ok(None),
        }
    }

    pub(super) fn traverse(
        &self,
        x: &View,
        count: Option<&str>,
        out: &mut String,
        consume: impl Fn(View, &str) -> ResultC<String>,
    ) -> ResultC<()> {
        let s = &x.code;
        let emit = |ty, code: String| consume(View::new(ty, code), "i");
        let limit = || count.ok_or("missing fixed length");
        match self.layout(x.ty) {
            Layout::Range(number) => {
                let step = if *number == Ty::WORD {
                    "add64"
                } else {
                    "int_add"
                };
                let apply = emit(*number, "current.start".into())?;
                writeln!(out," {} current={s}; for(word i=0;i<{};i++) {{ {apply} if(i+1<{}) current.start={step}(current.start,current.step); }}",t(x.ty),limit()?,limit()?).unwrap();
            }
            Layout::Handle(
                imre_ir::native::Handle::Names
                | imre_ir::native::Handle::Children(_)
                | imre_ir::native::Handle::Items(_),
            ) => {
                let field = self.sequence_item(x, "i")?;
                let apply = emit(field.ty, field.code)?;
                writeln!(out, " for(word i=0;i<{};i++) {{ {apply} }}", limit()?).unwrap();
            }
            Layout::List(elem, _) | Layout::Set(elem) if *elem == Ty::ERASED => {
                writeln!(
                    out,
                    " if({}) fail(&IM_RuntimeError,\"missing source payload\");",
                    self.length(x)?
                )
                .unwrap();
            }
            Layout::List(elem, _) => {
                let apply = emit(*elem, format!("({s})->data[i]"))?;
                writeln!(out, " for(word i=0;i<{};i++) {{ {apply} }}", limit()?).unwrap();
            }
            Layout::Set(key) => {
                let apply = emit(*key, "key".into())?;
                writeln!(out," word pos=0; {} key; for(word i=0;next_key_{}({s},&pos,&key);++i) {{ {apply} }}",t(*key),t(x.ty)).unwrap();
            }
            Layout::Dict(..) | Layout::DictView { .. } => {
                let item = self.mapping_item(x, "i")?;
                let apply = consume(item, "i")?;
                writeln!(out, " for (word i=0;i<{};++i) {{ {apply} }}", limit()?).unwrap();
            }
            Layout::Bytes | Layout::Argv => {
                let apply = if x.ty == Ty::BYTES {
                    emit(Ty::WORD, format!("((word)(unsigned char)({s}).p[i])"))?
                } else {
                    emit(Ty::TEXT, "argument(i)".into())?
                };
                writeln!(out, " for(word i=0;i<{};i++) {{ {apply} }}", limit()?).unwrap();
            }
            Layout::Tuple(parts) => {
                for (i, &ty) in parts.iter().enumerate() {
                    writeln!(
                        out,
                        " {}",
                        consume(View::new(ty, format!("({s}).a{i}")), &i.to_string())?
                    )
                    .unwrap();
                }
            }
            Layout::Iterator { item, .. } => {
                let step = self.step_ty(*item)?;
                let apply = if *item == Ty::ERASED {
                    r#"fail(&IM_RuntimeError,"missing iterator payload");"#.into()
                } else {
                    emit(*item, "step.item".into())?
                };
                writeln!(
                    out,
                    " for (;;) {{ {} step={}; if(!step.ready) break; {apply} }}",
                    t(step),
                    self.advance(x.ty, s)
                )
                .unwrap();
            }
            Layout::Text => {
                let apply = emit(Ty::TEXT, "ch".into())?;
                writeln!(
                    out,
                    " for(word i=0;i<({s}).n;) {{ text ch=text_next({s},&i); {apply} }}"
                )
                .unwrap();
            }
            _ => {
                return Err(format!(
                    "unsupported sequence input {:?}",
                    self.layout(x.ty)
                ));
            }
        }
        Ok(())
    }

    pub(super) fn extend(&self, dst: &View, x: &View, elem: Ty, out: &mut String) -> ResultC<()> {
        let id = t(dst.ty);
        let v = &dst.code;
        if matches!(self.layout(x.ty), Layout::List(..)) {
            // List self-extension reads exactly the original prefix.
            writeln!(out, " {{ {id} extended;").unwrap();
            self.sequence(
                imre_analysis::ListOp::Extend,
                &[dst.clone(), x.clone()],
                &View::new(dst.ty, "extended"),
                Allocation::None,
                out,
            )?;
        } else {
            let length = self.fixed_count(x)?;
            out.push_str(" {\n");
            if let Some(length) = &length {
                writeln!(out, " word count={length};").unwrap();
            }
            self.traverse(x, length.as_ref().map(|_| "count"), out, |src, _| {
                Ok(format!("append_{id}({v},{});", self.convert(&src, elem)?))
            })?;
        }
        out.push_str(" }\n");
        Ok(())
    }

    fn octet(&self, x: &View) -> ResultC<String> {
        self.each(x,|x|{
            let s=&x.code;
            Ok(match self.layout(x.ty){
                Layout::Word | Layout::Bool=>format!("checked_octet({s})"),
                Layout::Integer=>format!("checked_octet(int_bound({s}))"),
                other=>{
                    let kind=other.exact_kind().and_then(imre_analysis::Kind::noncallable).ok_or("unresolved __index__ protocol")?;
                    format!(r#"(fail(&IM_TypeError,"'{kind}' object cannot be interpreted as an integer"),0)"#)
                }
            })
        })
    }

    pub(super) fn construct(&self, args: &[View], dst: &View, out: &mut String) -> ResultC<String> {
        let v = &dst.code;
        let id = t(dst.ty);
        let [x] = args else {
            return match (self.layout(dst.ty), args) {
                (Layout::List(..), []) => Ok(format!("new_{id}(0)")),
                (Layout::Dict(..) | Layout::Set(_), []) => Ok(format!("new_{id}()")),
                (Layout::Bytes, []) => Ok(r#"(text){"",0}"#.to_owned()),
                _ => Err("unsupported collection construction".into()),
            };
        };
        let s = &x.code;
        if dst.ty == Ty::BYTES {
            match self.layout(x.ty) {
                Layout::Bytes => return Ok(s.clone()),
                Layout::Text => {
                    return Ok(
                        r#"(fail(&IM_TypeError,"string argument without an encoding"),(text){0})"#
                            .into(),
                    );
                }
                Layout::Bool | Layout::Word => return Ok(format!("zero_bytes({s})")),
                Layout::Integer => {
                    return Ok(format!(
                        r#"((!fits({s}))?(fail(&IM_OverflowError,"cannot fit 'int' into an index-sized integer"),(text){{0}}):zero_bytes(({s}).w))"#
                    ));
                }
                other @ (Layout::None | Layout::Float | Layout::Slice(_)) => {
                    let kind = other.exact_kind().unwrap().noncallable().unwrap();
                    return Ok(format!(
                        r#"(fail(&IM_TypeError,"cannot convert '{kind}' object to bytes"),(text){{0}})"#
                    ));
                }
                _ => (),
            }
        }
        let length = self.fixed_count(x)?;
        out.push_str(" {\n");
        if let Some(length) = &length {
            writeln!(out, " word count={length};").unwrap();
        }
        let count = length.as_ref().map(|_| "count");
        match self.layout(dst.ty) {
            Layout::List(elem, _) => {
                writeln!(out, " {v}=new_{id}({});", count.unwrap_or("0")).unwrap();
                self.traverse(x, count, out, |src, index| {
                    let value = self.convert(&src, *elem)?;
                    Ok(if count.is_some() {
                        format!("{v}->data[{index}]={value};")
                    } else {
                        format!("append_{id}({v},{value});")
                    })
                })?;
                if count.is_some() {
                    writeln!(out, " {v}->n=count;").unwrap();
                }
            }
            Layout::Set(key) => {
                writeln!(out, " {v}=new_{id}();").unwrap();
                self.traverse(x, count, out, |src, _| {
                    Ok(format!("insert_{id}({v},{});", self.convert(&src, *key)?))
                })?;
            }
            Layout::Bytes if count.is_some() => {
                out.push_str(" char *data=count ? (char*)atomic_heap((size_t)count) : NULL;\n");
                self.traverse(x, count, out, |src, i| {
                    Ok(format!("data[{i}]={};", self.octet(&src)?))
                })?;
                writeln!(out, " {v}=(text){{count ? data : \"\",count}};").unwrap();
            }
            Layout::Bytes => {
                out.push_str(" byte_builder buffer={0};\n");
                self.traverse(x, count, out, |src, _| {
                    Ok(format!("push_octet(&buffer,{});", self.octet(&src)?))
                })?;
                writeln!(
                    out,
                    " {v}=(text){{buffer.p ? buffer.p : \"\",buffer.size}};"
                )
                .unwrap();
            }
            _ => return Err("unsupported collection construction".into()),
        }
        out.push_str(" }\n");
        Ok(v.clone())
    }
}
