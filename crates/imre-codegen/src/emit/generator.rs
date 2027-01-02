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

impl Emit<'_> {
    /// Adapter routines thread the *current caller's* active exception
    /// only where one of their producers can inspect it.
    pub(super) fn cursor_context(&self, ty: Ty) -> bool {
        match self.layout(ty) {
            Layout::Iterator {
                source: Traversal::Generator(f),
                ..
            } => self.p.analysis.frame(*f).observes_handler(),
            Layout::Iterator { source, .. } => source
                .inputs()
                .iter()
                .any(|&part| self.cursor_context(part)),
            _ => false,
        }
    }

    pub(super) fn advance(&self, ty: Ty, expr: &str) -> String {
        let extra = if self.cursor_context(ty) {
            ", im_iter_handled"
        } else {
            ""
        };
        format!("advance_{}({expr}{extra})", t(ty))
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
            let actual = self.each(&View::new(g.sent, "sent"), |x| {
                Ok((x.ty != Ty::NONE).to_string())
            })?;
            writeln!(out, r#" if (!x->state && ({actual})) fail("TypeError","can't send non-None value to a just-started generator");"#).unwrap();
        }
        out.push_str(
            r#" if (x->state==UINT32_MAX-1) fail("ValueError","generator already executing");
 if (x->state==UINT32_MAX) {
    if (injected && !closing) raise_error(*injected);
    return result;
 }
"#,
        );
        Ok(())
    }

    /// Explicit consumers can observe the completion value. A loop
    /// uses advance() instead, without materializing a StopIteration.
    pub(super) fn resume_method(
        &self,
        action: imre_analysis::GeneratorOp,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        use imre_analysis::GeneratorOp::*;
        let cursor = &args[0];
        let Layout::Iterator {
            source: Traversal::Generator(f),
            ..
        } = self.layout(cursor.ty)
        else {
            return Err("generator operation needs a resumable cursor".into());
        };
        if action == Iter {
            return self.convert(cursor, dst.ty);
        }
        let g = &self.p.generators[f];
        let label = &dst.code;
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
                    self.as_error(&args[1])?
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
        let value = View::new(g.completion, format!("{completion}.value"));
        if close {
            writeln!(
                out,
                r#" if ({result}.ready) fail("RuntimeError","generator ignored GeneratorExit");"#
            )
            .unwrap();
            let yes = self.convert(&value, dst.ty)?;
            let no = self.convert(&View::new(Ty::NONE, "0"), dst.ty)?;
            return Ok(format!("({completion}.returned?({yes}):({no}))"));
        }
        writeln!(out, " if (!{result}.ready) {{").unwrap();
        if g.completion != Ty::NONE {
            let text = self.each(&value, |arm| {
                if arm.ty == Ty::NONE {
                    Ok("(text){\"\",0}".into())
                } else {
                    self.formatted(Presentation::Str, arm)
                }
            })?;
            writeln!(
                out,
                r#" if ({completion}.returned) raise_error(make_error("StopIteration",{text}));"#
            )
            .unwrap();
        }
        out.push_str(" fail(\"StopIteration\",\"\"); }\n");
        self.convert(&View::new(g.item, format!("{result}.item")), dst.ty)
    }

    pub(super) fn resume_switch(&self, out: &mut String) -> ResultC<()> {
        let body = self.code();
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

    pub(super) fn finish_generator(&self, out: &mut String) {
        // StopIteration escaping user code differs from normal completion.
        out.push_str(
            r#" } catch (const im_error& ex) {
    memset(&x->saved,0,sizeof(x->saved)); x->state=UINT32_MAX;
    if (!strcmp(ex.name,"StopIteration")) fail("RuntimeError","generator raised StopIteration");
    if (closing && !strcmp(ex.name,"GeneratorExit")) return result;
    throw;
 }
"#,
        );
    }
}
