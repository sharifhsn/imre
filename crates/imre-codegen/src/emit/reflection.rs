//! Emit only the discriminants the program can observe. Class tokens
//! normally have no payload. A caught error supplies its own class name.
use super::*;
use imre_analysis::{ClassTest, Kind};

impl Emit<'_> {
    pub(super) fn logical(
        &self,
        x: &View,
        f: impl Fn(Kind, &View) -> ResultC<String>,
    ) -> ResultC<String> {
        self.each(x, |arm| {
            if let Layout::Nullable(c) = self.layout(arm.ty) {
                let yes = f(Kind::Record(*c), arm)?;
                let no = f(Kind::None, &View::new(Ty::NONE, "0"))?;
                return Ok(format!("(({}) ? ({yes}) : ({no}))", arm.code));
            }
            let kind = self
                .layout(arm.ty)
                .exact_kind()
                .ok_or_else(|| format!("no logical kind for {:?}", self.layout(arm.ty)))?;
            f(kind, arm)
        })
    }

    pub(super) fn class_of(
        &self,
        x: &View,
        f: impl Fn(Kind, &View) -> ResultC<String>,
    ) -> ResultC<String> {
        self.logical(x, |k, view| {
            if k != Kind::Iterator {
                return f(k.python_type().ok_or("missing logical class")?, view);
            }
            let Layout::Iterator {
                class: Some(shape), ..
            } = self.layout(view.ty)
            else {
                return Err("untracked cursor class".into());
            };
            let (first, second) = shape.alternatives();
            let yes = f(first, view)?;
            let Some(second) = second else { return Ok(yes) };
            let no = f(second, view)?;
            if yes == no {
                return Ok(yes);
            }
            let cond = match shape {
                imre_analysis::ClassShape::Range => format!("({})->short_range", view.code),
                imre_analysis::ClassShape::Text => format!("ascii_text(({})->source0)", view.code),
                imre_analysis::ClassShape::Fixed(_) => unreachable!(),
            };
            Ok(format!("({cond} ? ({yes}):({no}))"))
        })
    }

    pub(super) fn type_of(&self, x: &View, dst: Ty) -> ResultC<String> {
        if let Layout::Target(k, Ty::ERASED) = self.layout(dst)
            && k.is_class()
        {
            return Ok("0".into());
        }
        self.class_of(x, |target, view| {
            let token = if matches!(target, Kind::SyntaxType(_)) {
                format!("im_syntax_tag({})", view.code)
            } else if target == Kind::ExceptionType {
                let name = format!("({}).name", view.code);
                format!("(text){{{name},(word)strlen({name})}}")
            } else {
                "0".into()
            };
            let ty = match self.layout(dst) {
                Layout::Target(class, _) if *class == target => dst,
                Layout::Variant(arms) => {
                    arms.iter()
                        .find(|(a, _)| *a == target)
                        .ok_or("missing class alternative")?
                        .1
                }
                _ => return Err("incompatible result of type()".into()),
            };
            self.convert(&View::new(ty, token), dst)
        })
    }

    pub(super) fn metadata_text(&self, key: imre_analysis::Metadata, x: &View) -> ResultC<String> {
        self.logical(x, |k, arm| {
            if matches!(k, Kind::SyntaxType(_)) && key != imre_analysis::Metadata::Module {
                return Ok(format!("im_syntax_name({})", arm.code));
            }
            if k == Kind::ExceptionType {
                if key == imre_analysis::Metadata::Module {
                    return Ok(error_metadata(&arm.code, false));
                }
                return Ok(arm.code.clone());
            }
            let name = key
                .text(k, self.p.program)
                .ok_or("missing lexical metadata")?;
            Ok(format!("(text){{{},{}}}", quoted(name), name.len()))
        })
    }

    pub(super) fn class_text(&self, kind: Kind, x: &View, mode: Presentation) -> ResultC<String> {
        use imre_analysis::Metadata;
        if kind == Kind::ExceptionType {
            return Ok(self.join_text(&[
                View::new(Ty::TEXT, "(text){\"<class '\",8}"),
                View::new(Ty::TEXT, error_metadata(&x.code, true)),
                View::new(Ty::TEXT, "(text){\"'>\",2}"),
            ]));
        }
        let module = Metadata::Module
            .text(kind, self.p.program)
            .ok_or("missing class module")?;
        let path = Metadata::QualifiedName
            .text(kind, self.p.program)
            .ok_or("missing class path")?;
        let qualified = if module == "builtins" {
            format!("<class '{path}'>")
        } else {
            format!("<class '{module}.{path}'>")
        };
        let mut repr = String::new();
        if mode == Presentation::Ascii && !qualified.is_ascii() {
            for ch in qualified.chars() {
                let code = u32::from(ch);
                match code {
                    0..=127 => repr.push(ch),
                    128..=255 => write!(repr, "\\x{code:02x}").unwrap(),
                    256..=65535 => write!(repr, "\\u{code:04x}").unwrap(),
                    _ => write!(repr, "\\U{code:08x}").unwrap(),
                }
            }
        } else {
            repr = qualified;
        }
        Ok(format!("(text){{{},{}}}", quoted(&repr), repr.len()))
    }

    pub(super) fn class_check(&self, x: &View, info: &View, subclass: bool) -> ResultC<String> {
        if subclass {
            self.logical(x, |subject, view| {
                self.class_info(subject, view, info, true)
            })
        } else {
            self.class_of(x, |class, view| self.class_info(class, view, info, false))
        }
    }

    fn class_info(&self, subject: Kind, x: &View, info: &View, subclass: bool) -> ResultC<String> {
        self.logical(info, |target, arm| {
            if let Layout::Tuple(elements) = self.layout(arm.ty) {
                let mut result = String::from("false");
                for (i, &ty) in elements.iter().enumerate() {
                    let element = View::new(ty, format!("({}).a{i}", arm.code));
                    let check = self.class_info(subject, x, &element, subclass)?;
                    write!(result, " || ({check})").unwrap();
                }
                return Ok(format!("({result})"));
            }
            let name = || format!("({}).{}", x.code, if subclass { "p" } else { "name" });
            let base = || format!("({}).p", arm.code);
            let error = |msg: &str| format!("(fail(\"TypeError\",{}),false)", quoted(msg));
            Ok(
                match self.p.analysis.hierarchy.check(subject, target, true) {
                    ClassTest::Known(b) => b.to_string(),
                    ClassTest::DerivedFrom(c) => unwind::predicate(&name(), |kind| kind.is_a(c)),
                    ClassTest::BaseOf(c) => unwind::predicate(&base(), |kind| c.is_a(kind)),
                    ClassTest::Dynamic => dynamic_error_test(&name(), &base()),
                    ClassTest::Syntax => {
                        let tag = if subclass {
                            x.code.clone()
                        } else {
                            format!("im_syntax_tag({})", x.code)
                        };
                        match (subject, target) {
                            (Kind::SyntaxType(_), Kind::SyntaxType(_)) => {
                                format!("(({tag})==({}))", arm.code)
                            }
                            (Kind::SyntaxType(_), Kind::Class(c)) => {
                                self.p.program.syntax_kind(c).map_or_else(
                                    || "false".into(),
                                    |k| format!("imre_syntax_v1_is_a({tag},{})", k as u8),
                                )
                            }
                            (Kind::Class(c), Kind::SyntaxType(_)) => {
                                let mut test = "false".to_owned();
                                for &base in self.p.analysis.hierarchy.order(c) {
                                    if let Some(k) = self.p.program.syntax_kind(base) {
                                        write!(test, " || ({}=={})", arm.code, k as u8).unwrap();
                                    }
                                }
                                format!("({test})")
                            }
                            _ => return Err("invalid syntax class test".into()),
                        }
                    }
                    ClassTest::InvalidSubject => error("issubclass() arg 1 must be a class"),
                    ClassTest::InvalidTarget if subclass => {
                        error("issubclass() arg 2 must be a class, a tuple of classes, or a union")
                    }
                    ClassTest::InvalidTarget => {
                        error("isinstance() arg 2 must be a type, a tuple of types, or a union")
                    }
                    ClassTest::Unknown => {
                        return Err(format!("unresolved runtime class of {subject:?}"));
                    }
                },
            )
        })
    }
}

/// Native extensions can export their own classes. Caught exceptions
/// carry an unqualified name. Resolve its module only on observation.
pub(super) fn error_metadata(name: &str, qualified: bool) -> String {
    let mut text = if qualified {
        name.to_string()
    } else {
        r#"(text){"builtins",8}"#.into()
    };
    for &e in ErrorClass::ALL.iter().filter(|e| e.module() != "builtins") {
        let label = if qualified {
            format!("{}.{}", e.module(), e.name())
        } else {
            e.module().to_string()
        };
        text = format!(
            "(!strcmp(({name}).p,{})?(text){{{},{}}}:({text}))",
            quoted(e.name()),
            quoted(&label),
            label.len()
        );
    }
    text
}

/// Two independently selected exception types require the ancestor
/// relation. Emit only if this operation is live in the output program.
fn dynamic_error_test(name: &str, base: &str) -> String {
    let mut test = format!("(!strcmp({name},{base})");
    for &kind in ErrorClass::ALL {
        if ErrorClass::ALL.iter().any(|k| k.parent() == Some(kind)) {
            let pred = unwind::predicate(name, |k| k != kind && k.is_a(kind));
            write!(
                test,
                " || (!strcmp({base},{}) && ({pred}))",
                quoted(kind.name())
            )
            .unwrap();
        }
    }
    test.push(')');
    test
}
