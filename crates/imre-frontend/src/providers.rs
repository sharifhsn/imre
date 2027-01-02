//! Built-in providers precede files on the Python import path. Emit their
//! declarations as ordinary semantic initializers. Imports, aliases,
//! re-exports and class lookup then share the Python module machinery.
use imre_ir::{
    Body, Builder, Class, ClassDef, File, NativeClass, Op, Program, Span, Value, syntax,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Provider {
    Ast,
}

impl Provider {
    pub(super) fn named(name: &str) -> Option<Self> {
        match name {
            "_ast" => Some(Self::Ast),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ast => "_ast",
        }
    }

    pub(super) fn declare(self, p: &mut Program, file: File, b: &mut Builder) {
        let mut m = Module { p, file, b };
        for (name, value) in [
            ("__name__", Some(self.name())),
            ("__package__", Some("")),
            ("__doc__", None),
        ] {
            let op = value.map_or(Op::None, |s| Op::Str(m.p.names.intern(s)));
            let value = m.emit(op, &[]);
            m.store(name, value);
        }
        match self {
            Self::Ast => m.syntax(),
        }
    }
}

struct Module<'a> {
    p: &'a mut Program,
    file: File,
    b: &'a mut Builder,
}

impl Module<'_> {
    fn emit(&mut self, op: Op, args: &[Value]) -> Value {
        self.b.emit(Body::ENTRY, op, args, Span::default())
    }

    fn store(&mut self, name: &str, value: Value) {
        let key = self.p.names.intern(name);
        self.emit(Op::StoreGlobal(key), &[value]);
    }

    fn names(&mut self, keys: &[&str]) -> Value {
        let fields: Vec<_> = keys
            .iter()
            .map(|s| {
                let key = self.p.names.intern(s);
                self.emit(Op::Str(key), &[])
            })
            .collect();
        self.emit(Op::Tuple, &fields)
    }

    fn syntax(&mut self) {
        use syntax::Kind;
        for &(name, flags) in syntax::FLAGS {
            let key = self.p.names.intern(&flags.to_string());
            let value = self.emit(Op::Int(key), &[]);
            self.store(name, value);
        }

        // Python source has already been lowered. Metadata that can't be
        // named by any ordinary or finite reflected access is unnecessary.
        let labels = ["_fields", "__match_args__", "_attributes"].map(|key| self.p.names.find(key));
        let empty = self.names(&[]);
        let locations = labels[2].map(|_| self.names(&syntax::LOCATION_NAMES));
        let mut definitions = [None; Kind::ALL.len()];
        // _ast has a root, abstract families and concrete descendants.
        // A stable partition places each base before its subclasses.
        for kind in [Kind::Ast]
            .into_iter()
            .chain(
                Kind::ALL
                    .iter()
                    .copied()
                    .filter(|&k| k != Kind::Ast && k.schema().parent == Kind::Ast),
            )
            .chain(
                Kind::ALL
                    .iter()
                    .copied()
                    .filter(|k| k.schema().parent != Kind::Ast),
            )
        {
            let schema = kind.schema();
            let name = self.p.names.intern(schema.name);
            let mut operands = Vec::new();
            if kind != Kind::Ast {
                operands.push(definitions[schema.parent as usize].expect("declared base"));
            }
            let base_count = operands.len();
            let fields = if schema.fields.is_empty() || labels[..2] == [None, None] {
                empty
            } else {
                self.names(schema.field_names)
            };
            let attributes = if schema.located {
                locations.unwrap_or(empty)
            } else {
                empty
            };
            let mut members = Vec::new();
            for (key, value) in labels.into_iter().zip([fields, fields, attributes]) {
                if let Some(n) = key {
                    members.push(n);
                    operands.push(value);
                }
            }
            let class = Class::at(self.p.classes.len());
            self.p.classes.push(ClassDef {
                file: self.file,
                name,
                native: Some(NativeClass::Syntax(kind)),
                qualname: name,
                members,
                base_count,
            });
            let value = self.emit(Op::Class(class), &operands);
            definitions[kind as usize] = Some(value);
            self.store(schema.name, value);
        }
    }
}
