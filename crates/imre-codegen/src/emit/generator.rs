//! Typed lazy calls. Each native version has a private cursor type and
//! one resume routine. The saved states are mutually exclusive. Ordinary
//! SSA edge moves run on resumption, including unwind and close edges.
use super::*;

pub(super) fn frame(p: &Plan<'_>, f: Func, id: &str, out: &mut String) {
    let plan = p.body(f);
    writeln!(out, "struct obj_{id} {{ uint32_t state; union {{").unwrap();
    let params = p.program.function(f).body.params(Body::ENTRY);
    let mut state = |index: usize, fields: &[Value], env: Option<Ty>| {
        out.push_str(" struct {");
        if let Some(ty) = env {
            write!(out, " {} env;", t(ty)).unwrap();
        }
        for &v in fields {
            write!(out, " {} {};", t(plan.ty(v)), local(v)).unwrap();
        }
        if fields.is_empty() && env.is_none() {
            out.push_str(" uint8_t empty;");
        }
        writeln!(out, " }} s{index};").unwrap();
    };
    state(0, params, p.environment(f));
    for (i, point) in p.analysis.frame(f).suspensions.iter().enumerate() {
        state(i + 1, &point.saved, None);
    }
    out.push_str(" } saved; };\n");
    writeln!(
        out,
        "struct completed_{id} {{ bool returned; {} value; }};",
        t(p.generators[&f].completion)
    )
    .unwrap();
}

struct Drive {
    result: String,
    completion: String,
    item: View,
    value: View,
}

impl Emit<'_> {
    /// Adapter routines thread the *current caller's* active exception
    /// only where one of their producers can inspect it.
    pub(super) fn cursor_context(&self, ty: Ty) -> bool {
        match self.layout(ty) {
            Layout::Iterator {
                source: Traversal::Generator(f),
                ..
            } => self.p.analysis.frame(*f).observes_handler(),
            Layout::Iterator {
                source: Traversal::Map { apply, .. },
                ..
            } if self.p.analysis.frame(*apply).observes_handler() => true,
            Layout::Iterator { source, .. } => source
                .inputs()
                .iter()
                .any(|&part| self.cursor_context(part)),
            _ => false,
        }
    }

    pub(super) fn advance(&self, ty: Ty, expr: &str) -> String {
        self.advance_observing(ty, expr, "false")
    }

    /// Iteration discards StopIteration, while next(cursor) with no
    /// default preserves the original exception raised by a callback.
    pub(super) fn advance_observing(&self, ty: Ty, expr: &str, propagate: &str) -> String {
        let extra = if self.cursor_context(ty) {
            ", im_iter_handled"
        } else {
            ""
        };
        if matches!(self.layout(ty), Layout::Iterator {source,..} if self.forwards_stop(source)) {
            format!("advance_{}({expr}{extra},{propagate})", t(ty))
        } else {
            format!("advance_{}({expr}{extra})", t(ty))
        }
    }

    /// Adapter delegation preserves a typed value, without raising a
    /// synthetic exception or changing the ordinary iteration ABI.
    pub(super) fn advance_into(&self, ty: Ty, expr: &str, dest: Ty, ptr: &str) -> String {
        if matches!(
            self.layout(ty),
            Layout::Iterator {
                source: Traversal::Sequence(_) | Traversal::File(_) | Traversal::Parts(_),
                ..
            }
        ) {
            return self.advance(ty, expr);
        }
        let extra = if self.cursor_context(ty) {
            ", im_iter_handled"
        } else {
            ""
        };
        format!("finish_{}_{}({expr}{extra},{ptr})", t(ty), t(dest))
    }

    pub(super) fn resume_signature(&self, g: &GeneratorPlan) -> ResultC<String> {
        let extra = if self.p.analysis.frame(self.f).observes_handler() {
            ", const im_error *handled"
        } else {
            ""
        };
        let cursor = t(self.plan().result);
        Ok(format!(
            "static {} resume_{cursor}({cursor} x, {} sent, const im_error *injected, bool closing, struct completed_{cursor} *completed{extra})",
            t(self.step_ty(g.item)?),
            t(g.sent)
        ))
    }

    pub(super) fn start_generator(&self, g: &GeneratorPlan, out: &mut String) -> ResultC<()> {
        let cursor = t(self.plan().result);
        writeln!(out, " {cursor} x=({cursor})heap(sizeof(*x)); x->state=0;").unwrap();
        if self.p.environment(self.f).is_some() {
            out.push_str(" x->saved.s0.env=env;\n");
        }
        for &param in self.code().params(Body::ENTRY) {
            let field = local(param);
            writeln!(out, " x->saved.s0.{field}={field};").unwrap();
        }
        writeln!(out, " return x;\n}}\n{} {{", self.resume_signature(g)?).unwrap();
        writeln!(out, " {} result={{0}};", t(self.step_ty(g.item)?)).unwrap();
        if let Some(env) = self.p.environment(self.f) {
            writeln!(out, " {} env;", t(env)).unwrap();
        }
        if g.sent != Ty::NONE {
            let actual = self.not_none(&View::new(g.sent, "sent"))?;
            writeln!(out, r#" if (!x->state && ({actual})) fail(&IM_TypeError,"can't send non-None value to a just-started generator");"#).unwrap();
        }
        out.push_str(
            r#" if (x->state==UINT32_MAX-1) fail(&IM_ValueError,"generator already executing");
 if (x->state==UINT32_MAX) {
    if (injected && !closing) raise_error(*injected);
    return result;
 }
"#,
        );
        Ok(())
    }

    // A nullable record encodes None in the pointer itself. This test
    // must not dispatch __bool__ or assume every non-unit ABI is present.
    fn not_none(&self, x: &View) -> ResultC<String> {
        self.logical(x, |kind, _| {
            Ok((kind != imre_analysis::Kind::None).to_string())
        })
    }

    /// Validate throw's argument before entering the target. A TypeError
    /// here must leave the suspended body and its handlers untouched.
    fn injected(&self, x: &View) -> ResultC<String> {
        self.each(x,|arm|match self.layout(arm.ty){
            Layout::Exception | Layout::Target(imre_analysis::Kind::ExceptionType,_) => self.as_error(arm),
            Layout::Target(k,_) if self.p.analysis.hierarchy.is_exception(*k)=>self.as_error(arm),
            _=>self.class_of(arm,|k,_|{
                let name=k.class_name(self.p.program).ok_or("throw argument with unknown class")?;
                let message=quoted(&format!("exceptions must be classes or instances deriving from BaseException, not {name}"));
                Ok(format!(r#"(fail(&IM_TypeError,{message}),(im_error){{}})"#))
            })
        })
    }

    /// One call sequence for explicit methods and the delegation loop.
    /// The caller chooses whether to expose or discard the return channel.
    fn drive(
        &self,
        action: imre_analysis::CursorOp,
        args: &[View],
        label: &str,
        out: &mut String,
    ) -> ResultC<Drive> {
        use imre_analysis::CursorOp::*;
        let cursor = &args[0];
        let Layout::Iterator {
            source: Traversal::Generator(f),
            ..
        } = self.layout(cursor.ty)
        else {
            return Err("generator operation needs a resumable cursor".into());
        };
        let g = &self.p.generators[f];
        let id = t(cursor.ty);
        let result = format!("step_{label}");
        let completion = format!("finished_{label}");
        let extra = if self.cursor_context(cursor.ty) {
            ", im_iter_handled"
        } else {
            ""
        };
        let sent = if action == Send {
            self.convert(&args[1], g.sent)?
        } else {
            self.convert(&View::new(Ty::NONE, "0"), g.sent)?
        };
        let injected = match action {
            Throw | Close => {
                let value = if action == Throw {
                    self.injected(&args[1])?
                } else {
                    unwind::error(ErrorClass::GeneratorExit, "(text){\"\",0}")
                };
                writeln!(out, " im_error injected_{label}={value};").unwrap();
                format!("&injected_{label}")
            }
            _ => "NULL".to_string(),
        };
        let close = action == Close;
        writeln!(out," struct completed_{id} {completion}={{0}}; {} {result}=resume_{id}({}, {sent}, {injected}, {close}, &{completion}{extra});",t(self.step_ty(g.item)?),cursor.code).unwrap();

        if close {
            writeln!(
                out,
                r#" if ({result}.ready) fail(&IM_RuntimeError,"generator ignored GeneratorExit");"#
            )
            .unwrap();
        }
        Ok(Drive {
            item: View::new(g.item, format!("{result}.item")),
            value: View::new(g.completion, format!("{completion}.value")),
            result,
            completion,
        })
    }

    pub(super) fn close_delegate(&self, cursor: &View, out: &mut String) -> ResultC<()> {
        if matches!(
            self.layout(cursor.ty),
            Layout::Iterator {
                source: Traversal::Generator(_),
                ..
            }
        ) {
            out.push_str(" {\n");
            self.drive(
                imre_analysis::CursorOp::Close,
                std::slice::from_ref(cursor),
                "delegated_close",
                out,
            )?;
            out.push_str(" }\n");
        }
        Ok(())
    }

    /// A delegate handles injected exceptions before the delegator.
    /// GeneratorExit runs its close protocol and is then re-raised in
    /// the parent, with the parent's original exception and message.
    pub(super) fn delegate(
        &self,
        channel: Resume,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<()> {
        use imre_analysis::CursorOp;
        let cursor = &args[0];
        let payload = &args[1];
        let label = &dst.code;
        let Layout::Iterator { source, .. } = self.layout(cursor.ty) else {
            return Err("invalid delegate".into());
        };
        if !matches!(source, Traversal::Generator(_)) {
            if channel == Resume::Throw {
                writeln!(out, " raise_error({});", payload.code).unwrap();
                return Ok(());
            }
            if payload.ty != Ty::NONE {
                let nonempty = self.not_none(payload)?;
                let message = self.class_of(cursor, |k, _| {
                    let name = k
                        .class_name(self.p.program)
                        .ok_or("missing iterator class")?;
                    Ok(quoted(&format!("'{name}' object has no attribute 'send'")))
                })?;
                writeln!(
                    out,
                    r#" if ({nonempty}) fail(&IM_AttributeError,{message});"#
                )
                .unwrap();
            }
            let Layout::Step {
                completion: dest,
                item,
            } = *self.layout(dst.ty)
            else {
                return Err("invalid adapter step".into());
            };
            if dest == Ty::NONE {
                writeln!(out, " {label}={};", self.advance(cursor.ty, &cursor.code)).unwrap();
            } else {
                let no = self.convert(&View::new(Ty::NONE, "0"), dest)?;
                let call =
                    self.advance_into(cursor.ty, &cursor.code, dest, &format!("&end_{label}"));
                writeln!(
                    out,
                    " {} end_{label}={no}; {} step_{label}={call};",
                    t(dest),
                    t(self.step_ty(item)?)
                )
                .unwrap();
                writeln!(out, " {label}.ready=step_{label}.ready; if ({label}.ready) {label}.item=step_{label}.item; else {label}.done=end_{label};").unwrap();
            }
            return Ok(());
        }
        let action = match channel {
            Resume::Send => CursorOp::Send,
            Resume::Throw => {
                writeln!(out, r#" if (({}).kind->closing) {{"#, payload.code).unwrap();
                self.close_delegate(cursor, out)?;
                writeln!(out, " raise_error({}); }}", payload.code).unwrap();
                CursorOp::Throw
            }
        };
        let Drive {
            result,
            completion,
            item: _,
            value,
        } = self.drive(action, args, label, out)?;
        let Layout::Step {
            completion: dest, ..
        } = *self.layout(dst.ty)
        else {
            return Err("invalid delegation step".into());
        };
        if dest == Ty::NONE {
            writeln!(out, " {label}={result};").unwrap();
        } else {
            let yes = self.convert(&value, dest)?;
            let no = self.convert(&View::new(Ty::NONE, "0"), dest)?;
            writeln!(out," {label}.ready={result}.ready; if ({label}.ready) {label}.item={result}.item; else {label}.done={completion}.returned?({yes}):({no});").unwrap();
        }
        Ok(())
    }

    /// Explicit consumers can observe the completion value. A loop
    /// uses advance() instead, without materializing a StopIteration.
    pub(super) fn resume_method(
        &self,
        action: imre_analysis::CursorOp,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        use imre_analysis::CursorOp::*;
        if action == Iter {
            return self.convert(&args[0], dst.ty);
        }
        let Drive {
            result,
            completion,
            item,
            value,
        } = self.drive(action, args, &dst.code, out)?;
        if action == Close {
            let yes = self.convert(&value, dst.ty)?;
            let no = self.convert(&View::new(Ty::NONE, "0"), dst.ty)?;
            return Ok(format!("({completion}.returned?({yes}):({no}))"));
        }
        writeln!(out, " if (!{result}.ready) {{").unwrap();
        self.raise_completion(&value, &completion, out)?;
        out.push_str(" fail(&IM_StopIteration,\"\"); }\n");
        self.demanded_item(&item, dst.ty)
    }

    pub(super) fn raise_completion(
        &self,
        value: &View,
        completion: &str,
        out: &mut String,
    ) -> ResultC<()> {
        if value.ty != Ty::NONE {
            let text = self.each(value, |arm| {
                if arm.ty == Ty::NONE {
                    Ok("(text){\"\",0}".into())
                } else {
                    self.formatted(Presentation::Str, arm)
                }
            })?;
            let error =
                self.capture_stop(unwind::error(ErrorClass::StopIteration, &text), value)?;
            writeln!(out, r#" if ({completion}.returned) raise_error({error});"#).unwrap();
        }
        Ok(())
    }

    pub(super) fn resume_switch(&self, out: &mut String) -> ResultC<()> {
        let body = self.code();
        if let Some(input) = self.p.generators[&self.f].owned_cursor {
            // A close before the first step never enters the producer.
            writeln!(out, " {}=NULL;", local(input)).unwrap();
        }
        out.push_str(
            " try {\n uint32_t state=x->state; x->state=UINT32_MAX-1;\n switch(state) {\n",
        );
        let restore = |out: &mut String, i: usize, fields: &[Value]| {
            writeln!(out, " case {i}: {{").unwrap();
            if i == 0 {
                out.push_str(" if (injected) raise_error(*injected);\n");
                if self.p.environment(self.f).is_some() {
                    out.push_str(" env=x->saved.s0.env;\n");
                }
            }
            for &v in fields {
                let field = local(v);
                writeln!(out, " {field}=x->saved.s{i}.{field};").unwrap();
            }
            // Once restored, the stack carries the active roots. Clearing
            // also drops stale fields from larger states in the same union.
            out.push_str(" memset(&x->saved,0,sizeof(x->saved));\n");
        };
        restore(out, 0, body.params(Body::ENTRY));
        out.push_str(" goto b0; }\n");
        for (i, point) in self.p.analysis.frame(self.f).suspensions.iter().enumerate() {
            let Term::Yield {
                resume,
                throw,
                close,
                ..
            } = body.term(point.block)
            else {
                return Err("missing resume continuation".into());
            };
            restore(out, i + 1, &point.saved);
            out.push_str(" if (injected) { pending=*injected; if (closing) {\n");
            self.edge(close, out)?;
            out.push_str(" } else {\n");
            self.edge(throw, out)?;
            out.push_str(" } } else {\n");
            self.edge(resume, out)?;
            out.push_str(" } }\n");
        }
        out.push_str(" default: abort(); }\n");
        Ok(())
    }

    pub(super) fn suspend(&self, b: BlockId, value: Value, out: &mut String) -> ResultC<()> {
        let g = &self.p.generators[&self.f];
        let rows = &self.p.analysis.frame(self.f).suspensions;
        let i = rows
            .binary_search_by_key(&b, |s| s.block)
            .map_err(|_| "missing suspension state")?;
        let state = i + 1;
        let item = self.convert(&self.view(value), g.item)?;
        writeln!(out, " result.ready=true; result.item={item};").unwrap();
        for &v in &rows[i].saved {
            let field = local(v);
            writeln!(out, " x->saved.s{state}.{field}={field};").unwrap();
        }
        writeln!(out, " x->state={state}; return result;").unwrap();
        Ok(())
    }

    pub(super) fn finish_generator(&self, out: &mut String) -> ResultC<()> {
        out.push_str(" } catch (const im_error& ex) {\n    memset(&x->saved,0,sizeof(x->saved)); x->state=UINT32_MAX;\n");
        // The exceptional result retains a private producer through the
        // handler, including any re-raise. Exhaustion needs no finalizer.
        out.push_str(" im_error leaving=ex;\n");
        if let Some(input) = self.p.generators[&self.f].owned_cursor {
            let cursor = self.view(input);
            writeln!(out, " if ({0} && {0}->state!=UINT32_MAX) retain_frame(&leaving,{0},+[](void *raw) {{ try {{",cursor.code).unwrap();
            writeln!(out, " {} owned=({0})raw;", t(cursor.ty)).unwrap();
            if self.cursor_context(cursor.ty) {
                out.push_str(" const im_error *im_iter_handled=NULL;\n");
            }
            self.close_delegate(&View::new(cursor.ty, "owned"), out)?;
            out.push_str(" } catch (const im_error& ignored) { fputs(\"Exception ignored while closing generator: \",stderr); report_error(ignored); end_handler(ignored); } });\n");
        }
        // Escaping user StopIteration becomes RuntimeError. The traceback
        // retaining its private sources follows the replacement error.
        out.push_str(
            r#"    if (ex.kind->stop) {
        im_error replacement=make_error(&IM_RuntimeError, im_error_text("generator raised StopIteration"));
#ifdef IM_FRAME_RELEASE
        replacement.frames=leaving.frames;
#endif
        raise_error(replacement);
    }
    if (closing && ex.kind->closing) { end_handler(leaving); return result; }
    throw leaving;
 }
"#,
        );
        Ok(())
    }
}
