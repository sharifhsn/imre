use super::*;
use imre_analysis::Kind;

impl Emit<'_> {
    pub(super) fn operand_error(&self, op: Operator, args: &[View]) -> ResultC<String> {
        self.class_of(&args[0],|l,_|self.class_of(&args[1],|r,_|{
            use imre_ir::Binary::{Add,Mul};
            use Builtin::{Str,Bytes,List,Tuple};
            use Operator::{Binary,Augment};
            let name=|k:Kind|k.class_name(self.p.program).ok_or("missing operator type name");
            let (lhs,rhs)=(name(l)?, name(r)?);
            let source=|k:Kind|matches!(k,Kind::Native(Str|Bytes|List|Tuple));
            let requires=|k:Kind,hook|matches!(k,Kind::Class(c) if self.p.analysis.special(self.p.program,c,hook)!=imre_analysis::Resolution::Absent);
            let message=match op{
                Augment(Add) if l==Kind::Native(List) => {
                    if requires(r,"__iter__")||requires(r,"__getitem__"){return Err("in-place sequence extension requires iteration".into())}
                    format!("'{rhs}' object is not iterable")
                }
                Binary(Add)|Augment(Add) if l==Kind::Native(Bytes)=>format!("can't concat {rhs} to bytes"),
                Binary(Add)|Augment(Add) if source(l)=>format!("can only concatenate {lhs} (not \"{rhs}\") to {lhs}"),
                Binary(Mul)|Augment(Mul) if source(l)||source(r)=>{
                    let k=if source(l){r}else{l};
                    if requires(k,"__index__"){return Err("sequence repetition requires __index__".into())}
                    format!("can't multiply sequence by non-int of type '{}'", name(k)?)
                }
                _=>op.error(lhs,rhs),
            };
            Ok(error(ErrorClass::TypeError,&format!("(text){{{},{}}}",quoted(&message),message.len())))
        }))
    }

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

    /// A bare class is instantiated at the raise, not at lookup.
    pub(super) fn as_error(&self, value: &View) -> ResultC<String> {
        self.each(value, |x| {
            Ok(match self.layout(x.ty) {
                Layout::Exception => x.code.clone(),
                Layout::Target(k, _) if self.p.analysis.hierarchy.is_exception(*k) => {
                    self.construct_error(*k, &[])?
                }
                Layout::Target(Kind::ExceptionType, _) => {
                    format!("make_error({},(text){{\"\",0}})", x.code)
                }
                _ => error(
                    ErrorClass::TypeError,
                    "(text){\"exceptions must derive from BaseException\",41}",
                ),
            })
        })
    }

    pub(super) fn construct_error(&self, k: Kind, args: &[View]) -> ResultC<String> {
        if let Kind::Class(c) = k {
            for name in [
                "__init__",
                "__new__",
                "__del__",
                "__str__",
                "__getattribute__",
                "__eq__",
            ] {
                if self.p.analysis.special(self.p.program, c, name)
                    != imre_analysis::Resolution::Absent
                {
                    return Err(format!("exception requires dispatch through {name}"));
                }
            }
        }
        let derived = |base| {
            self.p
                .analysis
                .hierarchy
                .exception_matches(k, Kind::Native(Builtin::Error(base)))
        };
        let detail = match args {
            [] => "(text){\"\",0}".to_string(),
            [x] => self.formatted(
                if derived(ErrorClass::KeyError) {
                    Presentation::Repr
                } else {
                    Presentation::Str
                },
                x,
            )?,
            _ => return Err("unsupported exception arguments".into()),
        };
        let error = format!("make_error(&{},{detail})", symbol(k));
        if let [x] = args
            && derived(ErrorClass::StopIteration)
        {
            self.capture_stop(error, x)
        } else {
            Ok(error)
        }
    }

    /// Validate all classes in the tuple, even after a matching element.
    /// Targets of isinstance can also be mixins. except requires an
    /// actual exception class.
    pub(super) fn handles(&self, ex: &View, ty: &View) -> ResultC<String> {
        self.each(ty,|target|{
            let mut names=Vec::new();
            let mut tests=Vec::new();
            let tuple=matches!(self.layout(target.ty),Layout::Tuple(_));
            let parts=match self.layout(target.ty){
                Layout::Tuple(parts)=>parts.as_slice(),
                _=>std::slice::from_ref(&target.ty),
            };
            let h=&self.p.analysis.hierarchy;
            let tag=format!("({}).kind",ex.code);
            for (i,&part) in parts.iter().enumerate(){
                match self.layout(part){
                    Layout::Target(k,_) if h.is_exception(*k)=>names.push(*k),
                    Layout::Target(Kind::ExceptionType,_)=>{
                        let name=if tuple{format!("({}).a{i}",target.code)}else{target.code.clone()};
                        tests.push(format!("im_derives({tag},{name})"));
                    }
                    Layout::Variant(_)=>return Err("exception tuple needs class dispatch".into()),
                    _=>return Ok("(fail(&IM_TypeError,\"catching classes that do not inherit from BaseException is not allowed\"),false)".into()),
                }
            }
            tests.push(predicate(h,&tag,|k|names.iter().any(|&base|h.exception_matches(k,base))));
            Ok(format!("({})",tests.join(" || ")))
        })
    }
}

fn symbol(k: Kind) -> String {
    match k {
        Kind::Native(Builtin::Error(e)) => format!("IM_{}", e.name()),
        Kind::Class(c) => format!("IM_user_error_{}", c.index()),
        _ => unreachable!("exception class expected"),
    }
}

pub(super) fn token(k: Kind) -> String {
    format!("&{}", symbol(k))
}

pub(super) fn error(kind: ErrorClass, message: &str) -> String {
    format!("make_error(&IM_{},{message})", kind.name())
}

/// Compare the smaller side of a closed set of nominal identities.
pub(super) fn predicate(
    h: &imre_analysis::Hierarchy,
    token: &str,
    accepts: impl Fn(Kind) -> bool,
) -> String {
    let (matched, other): (Vec<_>, Vec<_>) = h
        .exception_classes()
        .enumerate()
        .partition(|&(_, k)| accepts(k));
    let invert = other.len() < matched.len();
    let keys = if invert { other } else { matched };
    if keys.is_empty() {
        return invert.to_string();
    }
    let tests = keys
        .iter()
        .map(|(id, _)| format!("({token})->tag=={id}"))
        .collect::<Vec<_>>()
        .join(" || ");
    format!("{}({tests})", if invert { "!" } else { "" })
}

/// A class does not need a runtime allocation or a registry search.
/// Its descriptor has a private address, even when both names and
/// modules coincide. Clang can discard every unreferenced descriptor.
pub(super) fn declare(p: &Plan<'_>, out: &mut String) {
    use imre_analysis::Metadata;
    let h = &p.analysis.hierarchy;
    out.push_str("typedef struct { unsigned tag; unsigned char stop, closing; const char *name, *qualname, *module, *label; } im_error_class;\n");
    for (id, k) in h.exception_classes().enumerate() {
        let class = symbol(k);
        let name = Metadata::Name.text(k, p.program).expect("class name");
        let qual = Metadata::QualifiedName
            .text(k, p.program)
            .expect("qualified name");
        let module = Metadata::Module.text(k, p.program).unwrap_or("__main__");
        let label = if module == "builtins" {
            qual.to_owned()
        } else {
            format!("{module}.{qual}")
        };
        let special = |e| u8::from(h.exception_matches(k, Kind::Native(Builtin::Error(e))));
        writeln!(
            out,
            "static const im_error_class {class}={{{id},{},{},{},{},{},{}}};",
            special(ErrorClass::StopIteration),
            special(ErrorClass::GeneratorExit),
            quoted(name),
            quoted(qual),
            quoted(module),
            quoted(&label)
        )
        .unwrap();
    }
    if !p
        .types
        .rows()
        .any(|(_, t)| matches!(t, Layout::Target(Kind::ExceptionType, _)))
    {
        return;
    }
    // Dynamic vs dynamic is rare. It is the one case that needs the
    // general relation at runtime. Known targets use inline predicates.
    out.push_str("static inline int im_derives(const im_error_class *x,const im_error_class *base){if(x==base)return 1; switch(base->tag){\n");
    for (id, k) in h.exception_classes().enumerate() {
        let extra = predicate(h, "x", |e| e != k && h.exception_matches(e, k));
        if extra != "false" {
            writeln!(out, "case {id}:return {extra};").unwrap();
        }
    }
    out.push_str("default:return 0;}}\n");
}
