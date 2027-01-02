use super::*;
use imre_analysis::Kind;

impl Emit<'_> {
    /// Keep the original typed value, including references and aliases,
    /// separate from the printable detail. The solver requests this channel
    /// only when a live consumer reads the attribute.
    pub(super) fn capture_stop(&self, error: String, source: &View) -> ResultC<String> {
        if let Some(ty) = self.p.stop_value
            && source.ty != Ty::NONE
        {
            let value = self.convert(source, ty)?;
            Ok(format!("im_stop_error({error},{value})"))
        } else {
            Ok(error)
        }
    }

    /// A bare exception class is instantiated at the raise, not at lookup.
    pub(super) fn as_error(&self, value: &View) -> ResultC<String> {
        self.each(value, |x| {
            Ok(match self.layout(x.ty) {
                Layout::Exception => x.code.clone(),
                Layout::Target(Kind::Native(Builtin::Error(k)), _) => error(*k, "(text){\"\",0}"),
                Layout::Record(_) | Layout::Target(Kind::Class(_), _) => {
                    return Err("custom exception classes require a native payload layout".into());
                }
                _ => error(
                    ErrorClass::TypeError,
                    "(text){\"exceptions must derive from BaseException\",41}",
                ),
            })
        })
    }

    /// All exception names come from the generated program. Flatten a
    /// tuple only after evaluating the complete handler expression.
    pub(super) fn handles(&self, ex: &View, ty: &View) -> ResultC<String> {
        self.each(ty,|target|{
            let mut names=Vec::new();
            let parts=match self.layout(target.ty){
                Layout::Tuple(parts)=>parts.as_slice(),
                _=>std::slice::from_ref(&target.ty),
            };
            for &part in parts{
                match self.layout(part){
                    Layout::Target(Kind::Native(Builtin::Error(k)),_)=>names.push(*k),
                    Layout::Target(Kind::Class(_),_)|Layout::Variant(_)=>return Err("exception clause needs a resolved exception hierarchy".into()),
                    _=>return Ok("(fail(\"TypeError\",\"catching classes that do not inherit from BaseException is not allowed\"),false)".into()),
                }
            }
            Ok(predicate(&format!("({}).name",ex.code),|kind|names.iter().any(|&k|kind.is_a(k))))
        })
    }
}

pub(super) fn error(kind: ErrorClass, message: &str) -> String {
    format!("make_error({},{message})", quoted(kind.name()))
}

/// Compare the smaller side of a closed set. A broad check often needs
/// only a few exclusions. Both handlers and class predicates use this.
pub(super) fn predicate(name: &str, accepts: impl Fn(ErrorClass) -> bool) -> String {
    let (matched, other): (Vec<_>, Vec<_>) =
        ErrorClass::ALL.iter().copied().partition(|&k| accepts(k));
    let invert = other.len() < matched.len();
    let keys = if invert { other } else { matched };
    if keys.is_empty() {
        return invert.to_string();
    }
    let tests = keys
        .iter()
        .map(|k| format!("!strcmp({name},{})", quoted(k.name())))
        .collect::<Vec<_>>()
        .join(" || ");
    format!("{}({tests})", if invert { "!" } else { "" })
}
