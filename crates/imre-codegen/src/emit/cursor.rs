//! Emit typed step routines per distinct traversal and demanded result. Each source is
//! evaluated once. Composite cursors advance their lanes from left to right,
//! returning on the first exhausted input without restoring earlier ones.
use super::*;

impl Emit<'_> {
    /// Never read the placeholder of an uninhabited item channel. Keep
    /// a checked failure for malformed state, including in release builds.
    pub(super) fn demanded_item(&self, item: &View, dst: Ty) -> ResultC<String> {
        if item.ty == Ty::ERASED {
            Ok(format!(
                r#"(fail("RuntimeError","missing iterator payload"),({}){{0}})"#,
                t(dst)
            ))
        } else {
            self.convert(item, dst)
        }
    }

    pub(super) fn step_ty(&self, item: Ty) -> ResultC<Ty> {
        self.p
            .types
            .lookup(&Layout::Step {
                item,
                completion: Ty::NONE,
            })
            .ok_or_else(|| "missing cursor step type".into())
    }

    pub(super) fn iterator(&self, args: &[View], dst: &View, out: &mut String) -> ResultC<()> {
        let Layout::Iterator { source, class, .. } = self.layout(dst.ty) else {
            return Err("expected an iterator".into());
        };
        let v = &dst.code;
        let lanes = match source {
            Traversal::Parts(_) | Traversal::File(_) | Traversal::Generator(_) => {
                return Err("cursor requires a dedicated factory".into());
            }
            Traversal::Sequence(_) => &args[args.len() - 1..],
            Traversal::Zip(_) => &args[1..],
            Traversal::Map {
                callback, strict, ..
            } => {
                if !self.p.types.payload(*callback).empty() {
                    writeln!(
                        out,
                        " {v}->callback={};",
                        self.convert(&args[0], *callback)?
                    )
                    .unwrap();
                }
                if strict.is_none() {
                    writeln!(out, " {v}->strict={};", args[1].code).unwrap();
                }
                &args[2..]
            }
            Traversal::Enumerate { counter, .. } => {
                let mut start = args
                    .get(2)
                    .cloned()
                    .unwrap_or_else(|| View::new(Ty::WORD, "0"));
                if start.ty == Ty::BOOL {
                    start.ty = Ty::WORD
                }
                writeln!(out, " {v}->count={};", self.convert(&start, *counter)?).unwrap();
                &args[1..2]
            }
        };
        if source.inputs().len() != lanes.len() {
            return Err("iterator lane count mismatch".into());
        }
        for (i, (lane, &ty)) in lanes.iter().zip(source.inputs()).enumerate() {
            if let Some(class) = self
                .layout(ty)
                .exact_kind()
                .and_then(imre_analysis::Kind::noniterable)
            {
                writeln!(
                    out,
                    r#" fail("TypeError","'{class}' object is not iterable");"#
                )
                .unwrap();
                return Ok(());
            }
            if let Layout::Variant(tags) = self.layout(lane.ty)
                && let Some(tag) = tags.iter().position(|(_, ty)| *ty == Ty::NONE)
            {
                writeln!(
                    out,
                    " if ({}.tag=={tag}) fail(\"TypeError\",\"None is not iterable\");",
                    lane.code
                )
                .unwrap();
            }
            writeln!(out, " {v}->source{i}={};", self.convert(lane, ty)?).unwrap();
            if self.layout(ty).iterator_checks_size() {
                let source = View::new(ty, format!("{v}->source{i}"));
                writeln!(out, " {v}->size{i}={};", self.length(&source)?).unwrap();
            }
        }
        if let Some(imre_analysis::ClassShape::Range) = class {
            let Traversal::Sequence(input) = source else {
                return Err("invalid range iterator".into());
            };
            let src = format!("{v}->source0");
            let check = match self.layout(*input) {
                Layout::Range(Ty::WORD) => {
                    format!("short_range({src}.start,{src}.stop,{src}.step)")
                }
                Layout::Range(Ty::INTEGER) => format!(
                    "fits({src}.start)&&fits({src}.stop)&&fits({src}.step)&&short_range({src}.start.w,{src}.stop.w,{src}.step.w)"
                ),
                _ => return Err("invalid range iterator input".into()),
            };
            writeln!(out, " {v}->short_range={check};").unwrap();
        }
        Ok(())
    }

    pub(super) fn forwards_stop(&self, source: &Traversal) -> bool {
        match source {
            Traversal::Generator(_) | Traversal::Map { .. } => true,
            Traversal::Parts(_) | Traversal::File(_) | Traversal::Sequence(_) => false,
            Traversal::Enumerate { .. } | Traversal::Zip(_) => source
                .inputs()
                .iter()
                .any(|&t| matches!(self.layout(t), Layout::Iterator { .. })),
        }
    }

    pub(super) fn cursor_helpers(&self, out: &mut String) -> ResultC<()> {
        // Type IDs are in dependency order. The ordinary helpers come
        // first, as a strict map always probes with a discarding drive.
        let plain = self.p.types.rows().map(|(ty, _)| (ty, None));
        let paths = self
            .p
            .terminal_paths()
            .into_iter()
            .map(|(ty, dest)| (ty, Some(dest)));
        for (ty, finish) in plain.chain(paths) {
            let Layout::Iterator { source, item, .. } = self.layout(ty) else {
                continue;
            };
            let cursor = t(ty);
            let result = t(self.step_ty(*item)?);
            let context = self.cursor_context(ty);
            let formal = if context {
                ", const im_error *im_iter_handled"
            } else {
                ""
            };
            let (name, stop) = if let Some(dest) = finish {
                (
                    format!("finish_{cursor}_{}", t(dest)),
                    format!(", {} *terminal", t(dest)),
                )
            } else {
                let arg = if self.forwards_stop(source) {
                    ", bool propagate"
                } else {
                    ""
                };
                (format!("advance_{cursor}"), arg.to_owned())
            };
            writeln!(
                out,
                "static inline {result} {name}({cursor} x{formal}{stop}) {{ {result} step={{0}};"
            )
            .unwrap();
            let part = |i: usize| -> ResultC<View> {
                let Layout::Tuple(fields) = self.layout(*item) else {
                    return Err("expected a product item".into());
                };
                let ty = fields.get(i).ok_or("missing product field")?;
                Ok(View::new(*ty, format!("step.item.a{i}")))
            };
            match source {
                Traversal::Generator(f) => {
                    let extra = if context { ", im_iter_handled" } else { "" };
                    let sent =
                        self.convert(&View::new(Ty::NONE, "0"), self.p.generators[f].sent)?;
                    let done = self.p.generators[f].completion;
                    if let Some(dest) = finish {
                        let returned = self.convert(&View::new(done, "completed.value"), dest)?;
                        writeln!(out," struct completed_{cursor} completed={{0}}; step=resume_{cursor}(x,{sent},NULL,false,terminal?&completed:NULL{extra});").unwrap();
                        writeln!(out," if (!step.ready && terminal && completed.returned) *terminal={returned}; return step; }}").unwrap();
                    } else if done != Ty::NONE && self.p.analysis.raised_completions.contains(f) {
                        writeln!(out," struct completed_{cursor} completed={{0}}; step=resume_{cursor}(x,{sent},NULL,false,propagate?&completed:NULL{extra}); if (!step.ready && propagate) {{").unwrap();
                        self.raise_completion(
                            &View::new(done, "completed.value"),
                            "completed",
                            out,
                        )?;
                        writeln!(out, " }} return step; }}").unwrap();
                    } else {
                        writeln!(
                            out,
                            " return resume_{cursor}(x,{sent},NULL,false,NULL{extra}); }}"
                        )
                        .unwrap();
                    }
                    continue;
                }
                Traversal::Parts(method) => writeln!(
                    out,
                    " step.ready=span_pull(&x->parts,{},{},&step.item);",
                    method.binary,
                    method.op == imre_analysis::SpanOp::SplitLines
                )
                .unwrap(),
                Traversal::File(_) => out.push_str(
                    " step.item=im_file_read(&x->file,-1,true); step.ready=step.item.n!=0;\n",
                ),
                Traversal::Sequence(input) => {
                    self.pull(0, *input, View::new(*item, "step.item"), finish, out)?
                }
                Traversal::Enumerate { input, counter } => {
                    self.pull(0, *input, part(1)?, finish, out)?;
                    let index = part(0)?;
                    let advance = if *counter == Ty::WORD {
                        "add64(x->count,1)"
                    } else {
                        "int_add(x->count,small(1))"
                    };
                    writeln!(out, " {}=x->count; x->count={advance};", index.code).unwrap();
                }
                Traversal::Map { .. } => self.map_step(source, *item, finish, out)?,
                Traversal::Zip(lanes) => {
                    for (i, &input) in lanes.iter().enumerate() {
                        self.pull(i, input, part(i)?, finish, out)?;
                    }
                }
            }
            if !source.inputs().is_empty() {
                out.push_str(" step.ready=true;\n")
            }
            out.push_str(" return step; }\n");
        }
        Ok(())
    }

    /// A map remains resumable across errors in any lane or the callback.
    /// No generator state or intermediate argument tuple is needed.
    fn map_step(
        &self,
        source: &Traversal,
        item: Ty,
        finish: Option<Ty>,
        out: &mut String,
    ) -> ResultC<()> {
        let Traversal::Map {
            apply,
            callback,
            strict,
            inputs,
        } = source
        else {
            unreachable!()
        };
        let (apply, callback, policy) = (*apply, *callback, *strict);
        let strict = policy;
        let check_lengths = strict != Some(false) && inputs.len() > 1;
        let strict = match strict {
            Some(false) => "false",
            Some(true) => "true",
            None => "x->strict",
        };
        let mut values = vec![View::new(
            callback,
            if self.p.types.payload(callback).empty() {
                "0"
            } else {
                "x->callback"
            },
        )];
        for (i, &input) in inputs.iter().enumerate() {
            let Layout::Iterator { item, .. } = self.layout(input) else {
                return Err("map requires cursor inputs".into());
            };
            let expr = format!("x->source{i}");
            let next = match (finish, policy) {
                (Some(_), Some(true)) => self.advance(input, &expr),
                (Some(dest), _) => {
                    self.advance_into(input, &expr, dest, &format!("({strict}?NULL:terminal)"))
                }
                (None, _) => {
                    self.advance_observing(input, &expr, &format!("propagate && !{strict}"))
                }
            };
            writeln!(
                out,
                " {} arg{i}={next}; if (!arg{i}.ready) {{",
                t(self.step_ty(*item)?)
            )
            .unwrap();
            if check_lengths {
                writeln!(out, " if ({strict}) {{").unwrap();
                if i == 0 {
                    // First input ran out. Probe further lanes in order,
                    // stopping after the first unpaired value.
                    for (j, &other) in inputs.iter().enumerate().skip(1) {
                        let probe = self.advance(other, &format!("x->source{j}"));
                        writeln!(out, " if ({probe}.ready) {}", unequal(j, "longer")).unwrap();
                    }
                } else {
                    writeln!(out, " {}", unequal(i, "shorter")).unwrap();
                }
                writeln!(out, " }}").unwrap();
            }
            writeln!(out, " return step; }}").unwrap();
            values.push(View::new(*item, format!("arg{i}.item")));
        }
        let frame = self.p.analysis.frame(apply);
        if !frame.reachable() {
            writeln!(
                out,
                r#" fail("RuntimeError","unreachable map application");"#
            )
            .unwrap();
            return Ok(());
        }
        let callee = self.p.body(apply);
        let params = self.p.program.function(apply).body.params(Body::ENTRY);
        let mut actuals = Vec::new();
        if frame.observes_handler() {
            actuals.push("im_iter_handled".into());
        }
        for (value, &param) in values.iter().zip(params) {
            actuals.push(self.convert(value, callee.ty(param))?);
        }
        let result = self.convert(&View::new(callee.result, "mapped"), item)?;
        if frame.can_raise_stop() {
            out.push_str(" try {\n");
        }
        let call = format!("{}({})", name(apply), actuals.join(","));
        let code = self.reuse_call(out, ReuseSite::Cursor(apply), call, |i| {
            Ok(values[i].clone())
        })?;
        writeln!(
            out,
            " {} mapped={code};\n step.item={result};",
            t(callee.result)
        )
        .unwrap();
        if frame.can_raise_stop() {
            out.push_str(" } catch (const im_error& ex) {\n");
            if let Some(dest) = finish {
                let ty = self.p.stop_value.ok_or("missing map stop payload")?;
                let value = self.convert(&View::new(ty, "saved"), dest)?;
                writeln!(
                    out,
                    r#" if (strcmp(ex.name,"StopIteration")) throw;
 if (terminal) {{ {} saved=im_stop_value(ex); *terminal={value}; }}"#,
                    t(ty)
                )
                .unwrap();
            } else {
                out.push_str(" if (propagate || strcmp(ex.name,\"StopIteration\")) throw;\n");
            }
            out.push_str(" return step;\n }\n");
        }
        Ok(())
    }

    fn pull(
        &self,
        lane: usize,
        input: Ty,
        dst: View,
        finish: Option<Ty>,
        out: &mut String,
    ) -> ResultC<()> {
        let s = format!("x->source{lane}");
        let i = format!("x->index{lane}");
        let v = &dst.code;
        let value = |ty, code: String| self.convert(&View::new(ty, code), dst.ty);
        match self.layout(input) {
            Layout::Range(number) => {
                let ready = self.truth(&View::new(input, &s))?;
                let next = value(*number, format!("{s}.start"))?;
                writeln!(out, " if (!({ready})) return step; {v}={next};").unwrap();
                if *number == Ty::WORD {
                    writeln!(out," if (__builtin_add_overflow({s}.start,{s}.step,&{s}.start)) {s}.start={s}.stop;").unwrap();
                } else {
                    writeln!(out, " {s}.start=int_add({s}.start,{s}.step);").unwrap();
                }
            }
            Layout::Set(key) => {
                let next = value(*key, format!("key{lane}"))?;
                writeln!(out,r#" if (!{s}) return step;
 if (x->size{lane}!={s}->n) {{ x->size{lane}=-1; fail("RuntimeError","Set changed size during iteration"); }}
 {} key{lane};
 if (!next_key_{}({s},&{i},&key{lane})) {{ {s}=NULL; return step; }}
 {v}={next};"#,t(*key),t(input)).unwrap();
            }
            Layout::Dict(..) | Layout::DictView { .. } => {
                let source = View::new(input, &s);
                let n = self.length(&source)?;
                let item = self.mapping_item(&source, &i)?;
                let next = self.convert(&item, dst.ty)?;
                writeln!(out,r#" if (!{s}) return step;
 if (x->size{lane}!={n}) {{ x->size{lane}=-1; fail("RuntimeError","dictionary changed size during iteration"); }}
 if ({i}>=x->size{lane}) {{ {s}=NULL; return step; }}
 {v}={next}; ++{i};"#).unwrap();
            }
            Layout::List(elem, _) => {
                let next = value(*elem, format!("{s}->data[{i}]"))?;
                let n = self.length(&View::new(input, &s))?;
                writeln!(
                    out,
                    " if (!{s} || {i}>={n}) {{ {s}=NULL; return step; }} {v}={next}; {i}++;"
                )
                .unwrap();
            }
            Layout::Handle(
                imre_ir::native::Handle::Names
                | imre_ir::native::Handle::Children(_)
                | imre_ir::native::Handle::Items(_),
            ) => {
                let base = View::new(input, &s);
                let field = self.sequence_item(&base, &i)?;
                let next = value(field.ty, field.code)?;
                let n = self.length(&base)?;
                writeln!(out, " if ({i}>={n}) return step; {v}={next}; {i}++;").unwrap();
            }
            Layout::Bytes => {
                let next = value(Ty::WORD, format!("((word)(unsigned char){s}.p[{i}])"))?;
                writeln!(out, " if ({i}>={s}.n) return step; {v}={next}; {i}++;").unwrap();
            }
            Layout::Text => {
                let next = value(Ty::TEXT, format!("text_next({s},&{i})"))?;
                writeln!(out, " if ({i}>={s}.n) return step; {v}={next};").unwrap();
            }
            Layout::Argv => {
                writeln!(out, " if ({i}>=im_argc) return step; {v}=argument({i}++);").unwrap();
            }
            Layout::Tuple(parts) => {
                writeln!(out, " switch ({i}) {{").unwrap();
                for (index, &ty) in parts.iter().enumerate() {
                    let next = value(ty, format!("{s}.a{index}"))?;
                    writeln!(out, " case {index}: {v}={next}; break;").unwrap();
                }
                writeln!(out, " default: return step; }} {i}++;").unwrap();
            }
            Layout::Iterator { item, .. } => {
                let step = t(self.step_ty(*item)?);
                let next = value(*item, format!("nested{lane}.item"))?;
                writeln!(
                    out,
                    " {step} nested{lane}={}; if (!nested{lane}.ready) return step; {v}={next};",
                    if let Some(dest) = finish {
                        self.advance_into(input, &s, dest, "terminal")
                    } else {
                        self.advance_observing(input, &s, "propagate")
                    }
                )
                .unwrap();
            }
            layout
                if layout
                    .exact_kind()
                    .and_then(imre_analysis::Kind::noniterable)
                    .is_some() =>
            {
                // Construction always raises before a value escapes.
                out.push_str(" return step;\n");
            }
            _ => return Err(format!("no iterator for {:?}", self.layout(input))),
        }
        Ok(())
    }
}

fn unequal(index: usize, relation: &str) -> String {
    let previous = if index == 1 {
        "argument 1".into()
    } else {
        format!("arguments 1-{index}")
    };
    format!(
        r#"fail("ValueError","map() argument {} is {relation} than {previous}");"#,
        index + 1
    )
}
