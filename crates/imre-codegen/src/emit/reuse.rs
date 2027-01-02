//! Keep an immediate key and a previous successful immediate result.
//! Never retain a pointer or postpone evaluating an input. The wide
//! integer representation can bypass this path on either side of a call.
use super::*;

pub(super) fn storage(reuse: &Reuse) -> String {
    format!(
        "struct {{ word key[{}], result; bool ready; }}",
        reuse.parts.len()
    )
}

impl Emit<'_> {
    pub(super) fn own_results(&self, out: &mut String) {
        for (&site, reuse) in &self.p.reuse {
            if let ReuseSite::Call(s) = site
                && s.function == self.f
            {
                writeln!(out, " {} prev_{}={{0}};", storage(reuse), s.value.index()).unwrap();
            }
        }
    }

    pub(super) fn reuse_call(
        &self,
        out: &mut String,
        site: ReuseSite,
        expression: String,
        input: impl Fn(usize) -> ResultC<View>,
    ) -> ResultC<String> {
        let Some(reuse) = self.p.reuse.get(&site) else {
            return Ok(expression);
        };
        let (slot, result) = match site {
            ReuseSite::Call(s) => (
                format!("prev_{}", s.value.index()),
                format!("out_{}", s.value.index()),
            ),
            ReuseSite::Cursor(_) => ("x->previous".into(), "cached".into()),
        };
        let mut parts = vec![];
        let mut guard = "true".to_string();
        let mut hit = format!("{slot}.ready");
        for (i, part) in reuse.parts.iter().enumerate() {
            let mut value = input(part.argument)?;
            if let Some(component) = part.component {
                let Layout::Tuple(fields) = self.layout(value.ty) else {
                    return Err("missing tuple key".into());
                };
                value = View::new(
                    fields[component as usize],
                    format!("({}).a{component}", value.code),
                );
            }
            let mut word = value.code;
            if value.ty == Ty::INTEGER {
                write!(guard, " && !({word}).z").unwrap();
                word = format!("({word}).w");
            }
            write!(hit, " && {slot}.key[{i}]==({word})").unwrap();
            parts.push(word);
        }
        let ty = self.p.body(reuse.callee).result;
        let cached = self.as_int(&View::new(Ty::WORD, format!("{slot}.result")), ty)?;
        writeln!(
            out,
            " {} {result}; if ({guard} && {hit}) {{ {result}={cached}; }} else {{",
            t(ty)
        )
        .unwrap();
        writeln!(out, " {result}={expression};").unwrap();
        let value = if ty == Ty::INTEGER {
            write!(guard, " && !{result}.z").unwrap();
            format!("{result}.w")
        } else {
            result.clone()
        };
        writeln!(out, " if ({guard}) {{").unwrap();
        for (i, word) in parts.iter().enumerate() {
            writeln!(out, " {slot}.key[{i}]={word};").unwrap();
        }
        writeln!(out, " {slot}.result={value}; {slot}.ready=true; }} }}").unwrap();
        Ok(result)
    }
}
