//! A closed set of writes determines the optional keys for each function.
//! Read-only source documentation needs no storage. A method can project
//! its function's environment, but cannot write it as a method attribute.
use super::*;
use imre_analysis::Kind;

impl Emit<'_> {
    fn initial_doc(&self, f: Func, dst: Ty) -> ResultC<String> {
        let value = if let Some(doc) = self.p.program.docstring(f) {
            let text = self.p.program.name(doc);
            View::new(
                Ty::TEXT,
                format!("(text){{{},{}}}", quoted(text), text.len()),
            )
        } else {
            View::new(Ty::NONE, "0")
        };
        self.convert(&value, dst)
    }

    pub(super) fn function_field(
        &self,
        f: Func,
        op: Op,
        args: &[View],
        dst: Ty,
        out: &mut String,
    ) -> ResultC<String> {
        let (Op::Get(n) | Op::Set(n) | Op::Delete(n)) = op else {
            return Err("invalid function member access".into());
        };
        let name = self.p.program.name(n);
        let doc = name == "__doc__";
        let receiver = &args[0];
        let Layout::Target(kind, payload) = *self.layout(receiver.ty) else {
            return Err("missing function receiver".into());
        };
        if !matches!(op, Op::Get(_)) && !matches!(kind, Kind::Function(_)) {
            let error = if doc {
                "attribute '__doc__' of 'method' objects is not writable".into()
            } else {
                format!(
                    "'method' object has no attribute '{name}' and no __dict__ for setting new attributes"
                )
            };
            writeln!(out, " fail(\"AttributeError\",{});", quoted(&error)).unwrap();
            return Ok("0".into());
        }
        let key = Place::FunctionField(f, n);
        let message = || quoted(&format!("'function' object has no attribute '{name}'"));
        let Some(&ty) = self.p.slots.get(&key) else {
            if doc {
                return self.initial_doc(f, dst);
            }
            writeln!(out, " fail(\"AttributeError\",{});", message()).unwrap();
            return Ok(format!("({}){{0}}", t(dst)));
        };
        let prefix = if self.p.environment(f).is_none() {
            String::new()
        } else if matches!(self.layout(payload), Layout::Bound { .. }) {
            format!("({}).env->", receiver.code)
        } else {
            format!("({})->", receiver.code)
        };
        let member = slot(key);
        let field = format!("{prefix}{member}");
        let flag = format!("{prefix}has_{member}");
        if !doc && !matches!(op, Op::Set(_)) {
            writeln!(out, " if (!{flag}) fail(\"AttributeError\",{});", message()).unwrap();
        }
        match op {
            Op::Get(_) => {
                let value = self.convert(&View::new(ty, field), dst)?;
                if doc {
                    let default = self.initial_doc(f, dst)?;
                    Ok(format!("({flag}?({value}):({default}))"))
                } else {
                    Ok(value)
                }
            }
            Op::Delete(_) if !doc => {
                writeln!(out, " {field}=({}){{0}}; {flag}=false;", t(ty)).unwrap();
                Ok("0".into())
            }
            _ => {
                // Deleting a function docstring resets it to None. It
                // does not restore the source text or remove the descriptor.
                let none = View::new(Ty::NONE, "0");
                let value = self.convert(args.get(1).unwrap_or(&none), ty)?;
                writeln!(out, " {field}={value}; {flag}=true;").unwrap();
                Ok("0".into())
            }
        }
    }
}
