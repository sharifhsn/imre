use super::*;

impl Emit<'_> {
    pub(super) fn arm(&self, x: &View, index: usize, ty: Ty) -> View {
        if self.p.types.payload(ty).empty() {
            View::new(ty, "0")
        } else {
            View::new(ty, format!("({}).a{index}", x.code))
        }
    }

    /// Select among a finite set of typed payloads. Only the chosen arm
    /// can observe its payload. This also permits per-arm checked coercions.
    pub(super) fn each(
        &self,
        x: &View,
        mut f: impl FnMut(&View) -> ResultC<String>,
    ) -> ResultC<String> {
        let Layout::Variant(tags) = self.layout(x.ty) else {
            return f(x);
        };
        let mut result = None;
        for (i, &(_, ty)) in tags.iter().enumerate().rev() {
            let arm = f(&self.arm(x, i, ty))?;
            result = Some(match result {
                None => arm,
                Some(other) => format!("(({}).tag=={i} ? {arm} : {other})", x.code),
            });
        }
        result.ok_or_else(|| "empty variant".into())
    }

    fn variant(&self, x: &View, dst: Ty, arms: &[(imre_analysis::Kind, Ty)]) -> ResultC<String> {
        if let Layout::Nullable(class) = self.layout(x.ty) {
            // A nullable pointer carries two logical alternatives in one
            // word. Reify the tag only when a wider union needs it.
            let record = self
                .p
                .types
                .lookup(&Layout::Record(*class))
                .ok_or("missing record type")?;
            let present = self.project(&View::new(record, &x.code), dst)?;
            let absent = self.project(&View::new(Ty::NONE, "0"), dst)?;
            return Ok(format!("(({}) ? {present} : {absent})", x.code));
        }
        let Some(i) = self.p.types.injection(x.ty, arms) else {
            return Err(format!(
                "no arm for {:?} in {:?}",
                self.layout(x.ty),
                self.layout(dst)
            ));
        };
        let (_, part) = arms[i];
        if self.p.types.payload(part).empty() {
            return Ok(format!("({}){{.tag={i}}}", t(dst)));
        }
        let value = self.convert(x, part)?;
        Ok(format!("({}){{.tag={i}, .a{i}={value}}}", t(dst)))
    }

    /// Edge narrowing can remove a tag. Keep a checked failure on the
    /// excluded path even if the solver proved it impossible.
    fn project(&self, arm: &View, dst: Ty) -> ResultC<String> {
        if self.p.types.bridge(arm.ty, dst).is_some() {
            return self.convert(arm, dst);
        }
        let (error, message) = if arm.ty == Ty::UNBOUND {
            ("UnboundLocalError", "unbound local")
        } else {
            ("RuntimeError", "invalid narrowing")
        };
        Ok(format!(
            "(fail(\"{error}\",\"{message}\"),({}){{0}})",
            t(dst)
        ))
    }

    pub(super) fn convert(&self, x: &View, dst: Ty) -> ResultC<String> {
        use Conversion::*;
        let s = &x.code;
        Ok(match self.p.types.bridge(x.ty, dst) {
            Some(Same | Nullable) => s.clone(),
            Some(CheckedSyntax(tag)) => format!(
                "(imre_syntax_v1_is_a(im_syntax_tag({s}),{tag}) ? ({s}) : (fail(\"RuntimeError\",\"invalid syntax narrowing\"),(im_syntax){{0}}))"
            ),
            Some(Null) => format!("({})NULL", t(dst)),
            Some(CheckedPresent) => format!(
                "(({s}) ? ({s}) : (fail(\"AttributeError\",\"unexpected None\"), ({})NULL))",
                t(dst)
            ),
            Some(CheckedAbsent) => {
                format!("(({s}) ? (fail(\"RuntimeError\",\"expected None\"),0) : 0)")
            }
            Some(Widen) => format!("small({s})"),
            Some(CheckedWord) => format!("exact_word({s})"),
            Some(Dispatch) if matches!(self.layout(x.ty), Layout::Variant(_)) => {
                self.each(x, |arm| self.project(arm, dst))?
            }
            Some(Dispatch) => {
                let Layout::Variant(arms) = self.layout(dst) else {
                    return Err("invalid dispatch".into());
                };
                self.variant(x, dst, arms)?
            }
            None => {
                return Err(format!(
                    "cannot convert {:?} into {:?}",
                    self.layout(x.ty),
                    self.layout(dst)
                ));
            }
        })
    }

    pub(super) fn truth(&self, x: &View) -> ResultC<String> {
        use Layout::*;
        let s = &x.code;
        Ok(match self.layout(x.ty) {
            Variant(_) => self.each(x, |arm| self.truth(arm))?,
            None => "false".into(),
            Record(c) | Nullable(c)
                if ["__bool__", "__len__"].into_iter().any(|hook| {
                    self.p.analysis.special(self.p.program, *c, hook)
                        != imre_analysis::Resolution::Absent
                }) =>
            {
                return Err("unresolved truth protocol".into());
            }
            Complex=>format!("(({s}).real!=0 || ({s}).imag!=0)"),
            Bool | Word | Float | Nullable(_) => format!("(({s})!=0)"),
            Integer => format!("int_truth({s})"),
            Text | Bytes => format!("(({s}).n!=0)"),
            Argv => "(im_argc!=0)".into(),
            Handle(imre_ir::native::Handle::Children(_) | imre_ir::native::Handle::Items(_))=>format!("(im_children_len({s})!=0)"),
            Handle(imre_ir::native::Handle::Names)=>format!("(({s}).n!=0)"),
            Handle(_)=>"true".into(),
            Target(imre_analysis::Kind::NotImplemented,_)=>"(fail(\"TypeError\",\"NotImplemented should not be used in a boolean context\"),false)".into(),
            Exception | Record(_) | Iterator { .. } | Target(..) | Slice(_) | Erased => {
                "true".into()
            }
            Tuple(ts) => (!ts.is_empty()).to_string(),
            List(_, Extent::Inline(_)) => "true".into(),
            List(..) | Set(_) | Dict(..) => format!("(({s})->n!=0)"),
            DictView { .. } => format!("({}!=0)", self.length(x)?),
            Range(ty) if *ty == Ty::WORD => {
                format!("(({s}).step>0 ? ({s}).start<({s}).stop : ({s}).start>({s}).stop)")
            }
            Range(_) => format!(
                "(int_cmp(({s}).step,small(0))>0 ? int_cmp(({s}).start,({s}).stop)<0 : int_cmp(({s}).start,({s}).stop)>0)"
            ),
            _ => return Err(format!("unsupported truth test on {:?}", self.layout(x.ty))),
        })
    }

    pub(super) fn as_int(&self, x: &View, ty: Ty) -> ResultC<String> {
        let s = &x.code;
        match (x.ty, ty) {
            (Ty::BOOL, Ty::WORD | Ty::BOOL) => Ok(format!("(word)({s})")),
            (Ty::BOOL, Ty::INTEGER) => Ok(format!("small({s})")),
            (Ty::WORD, Ty::BOOL) => Ok(format!("(bool)({s})")),
            _ => self.convert(x, ty),
        }
    }

    pub(super) fn as_index(&self, x: &View) -> ResultC<String> {
        match x.ty {
            Ty::INTEGER => Ok(format!("int_index({})", x.code)),
            Ty::BOOL | Ty::WORD => Ok(x.code.clone()),
            _ => Err(format!("unsupported index {:?}", self.layout(x.ty))),
        }
    }

    pub(super) fn as_float(&self, x: &View) -> ResultC<String> {
        match x.ty {
            Ty::INTEGER => Ok(format!("as_double({})", x.code)),
            Ty::BOOL | Ty::WORD => Ok(format!("(double)({})", x.code)),
            Ty::FLOAT => Ok(x.code.clone()),
            _ => Err(format!(
                "unsupported float conversion {:?}",
                self.layout(x.ty)
            )),
        }
    }
}
