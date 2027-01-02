//! Lower bound span calls after argument evaluation. Split cursors retain
//! byte offsets even for Unicode. Only consumers materialize a typed list.
use super::*;
use imre_analysis::{SpanMethod, SpanOp};

impl Emit<'_> {
    fn span_set(&self, m: SpanMethod, chars: Option<&View>) -> ResultC<String> {
        let space = "(span_set){0}";
        let Some(value) = chars else {
            return Ok(space.into());
        };
        self.each(value, |v| {
            if v.ty == Ty::NONE {
                return Ok(space.into());
            }
            if v.ty == Ty::span_receiver(m) {
                return Ok(format!("(span_set){{{},true}}", v.code));
            }
            Err("expected matching string or bytes separator".into())
        })
    }

    fn span_count(&self, value: Option<&View>, default: &str, keep: bool) -> ResultC<String> {
        let Some(value) = value else {
            return Ok(default.into());
        };
        self.each(value, |v| {
            let s = &v.code;
            let limit = if keep { "INT_MAX" } else { "INT64_MAX" };
            let lo = if keep { "INT_MIN" } else { "INT64_MIN" };
            let msg = if keep {
                "Python int too large to convert to C int"
            } else {
                "Python int too large to convert to C ssize_t"
            };
            let error = format!(r#"fail(&IM_OverflowError,"{msg}")"#);
            let index = match v.ty {
                Ty::INTEGER => format!("(({s}).z?({error},(word)0):({s}).w)"),
                Ty::BOOL | Ty::WORD => s.clone(),
                _ => return Err("expected integer split parameter".into()),
            };
            Ok(if keep {
                format!("({{word n={index}; if(n<{lo}||n>{limit}) {error}; n!=0;}})")
            } else {
                index
            })
        })
    }

    pub(super) fn span_call(
        &self,
        m: SpanMethod,
        args: &[View],
        keys: &[Symbol],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        use SpanOp::*;
        let (x, params) = args.split_first().ok_or("missing span receiver")?;
        let [first, second, _] = m.bind(self.p.program, params, keys)?;
        let binary = m.binary;
        let s = &x.code;
        let v = &dst.code;
        let ty = Ty::span_receiver(m);
        Ok(match m.op {
            StartsWith | EndsWith => self.affix(m, x, &params[0], &params[1..], dst, out)?,
            Strip | LStrip | RStrip => {
                let chars = self.span_set(m, first)?;
                format!(
                    "span_strip({s},{chars},{binary},{},{})",
                    m.op != RStrip,
                    m.op != LStrip
                )
            }
            IsSpace => format!("span_isspace({s},{binary})"),
            IsAscii => format!("ascii_text({s})"),
            RemovePrefix | RemoveSuffix => {
                let a = &params[0];
                if a.ty != ty {
                    return Err("expected matching string or bytes affix".into());
                }
                format!("span_remove({s},{},{})", a.code, m.op == RemoveSuffix)
            }
            Split | SplitLines => {
                let lines = m.op == SplitLines;
                let setup = if lines {
                    let keep = self.span_count(first, "false", true)?;
                    format!("span_start({s},(span_set){{0}},{keep})")
                } else {
                    let sep = self.span_set(m, first)?;
                    let count = self.span_count(second, "-1", false)?;
                    format!("span_start({s},{sep},{count})")
                };
                match self.layout(dst.ty) {
                    Layout::Iterator {
                        source: Traversal::Parts(_),
                        ..
                    } => writeln!(out, " {v}->parts={setup};").unwrap(),
                    Layout::List(element, _) => {
                        let id = t(dst.ty);
                        let append = self.convert(&View::new(ty, "part"), *element)?;
                        writeln!(out," {{ span_parts cursor={setup}; text part; {v}=new_{id}(4); while(span_pull(&cursor,{binary},{lines},&part)) append_{id}({v},{append}); }}").unwrap();
                    }
                    _ => return Err("missing split storage".into()),
                }
                v.clone()
            }
            Join => self.span_join(ty, s, &params[0], dst, out)?,
        })
    }
    // A flat homogeneous list can be sized exactly. Stateful iterators
    // must run to exhaustion before reporting a bad element. A producer
    // exception takes precedence over the pending type error.
    fn span_join(
        &self,
        ty: Ty,
        sep: &str,
        source: &View,
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        let s = &source.code;
        if let Layout::List(item, _) = self.layout(source.ty)
            && *item == ty
        {
            return Ok(format!(
                "span_join({sep},({s})->data,{})",
                self.length(source)?
            ));
        }
        let count = self.fixed_count(source)?;
        out.push_str(" { text_writer joined={0}; word seen=0, bad=0; const char *invalid=NULL;\n");
        if let Some(n) = &count {
            writeln!(out, " word count={n};").unwrap();
        }
        self.traverse(source,count.as_ref().map(|_|"count"),out,|elem,_|{
            let item=View::new(elem.ty,"piece");
            let consume=self.each(&item,|a|{
                if a.ty==ty {return Ok(format!("(write_span(&joined,{}),0)",a.code));}
                let kind=self.layout(a.ty).exact_kind().and_then(imre_analysis::Kind::noncallable)
                    .ok_or("unknown item in string join")?;
                Ok(format!("(bad=seen,invalid={},0)",quoted(kind)))
            })?;
            Ok(format!("{{ {} piece={}; if(!invalid){{ if(seen) write_span(&joined,{sep}); (void)({consume}); ++seen; }} }}", t(item.ty),elem.code))
        })?;
        let d = &dst.code;
        let need = if ty == Ty::BYTES {
            "a bytes-like object"
        } else {
            "str instance"
        };
        writeln!(out,r#" if(invalid){{
            char *msg=(char*)atomic_heap(200);
            int n=snprintf(msg,200,"sequence item %" PRId64 ": expected {need}, %s found",bad,invalid);
            if(n<0 || n>=200) fail(&IM_TypeError,"invalid sequence item");
            raise_error(make_error(&IM_TypeError,(text){{msg,n}}));
        }}
        {d}=(text){{joined.data?joined.data:"",joined.used}}; }}"#).unwrap();
        Ok(d.clone())
    }
}
