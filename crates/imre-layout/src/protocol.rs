//! Preconditions for choosing direct namespace, field and construction
//! operations. These checks consume the closed graph. A custom hook must
//! have a planned call before it can displace a primitive operation.

use crate::selection::Selector;
use imre_analysis::{Place, Resolution};
use imre_ir::{Class, Op, Symbol};

impl Selector<'_> {
    pub(super) fn ordinary(&self, c: Class, hooks: &[&str]) -> Result<(), String> {
        for hook in hooks {
            if self.a.special(self.p, c, hook) != Resolution::Absent {
                return Err(format!(
                    "{} requires dispatch through {hook}",
                    self.p.name(self.p.class(c).name)
                ));
            }
        }
        Ok(())
    }

    pub(super) fn definition(&self, c: Class) -> Result<(), String> {
        let info = self.p.class(c);
        if self.a.hierarchy.order(c).len() > 1 {
            // __init_subclass__ searches the new class's actual MRO,
            // starting after the class just constructed.
            if let Some(n) = self.p.names.find("__init_subclass__")
                && self.a.hierarchy.order(c)[1..]
                    .iter()
                    .any(|&base| self.a.memory.contains_key(&Place::ClassMember(base, n)))
            {
                return Err("class creation requires __init_subclass__".into());
            }
        }
        for &n in &info.members {
            if matches!(self.p.name(n), "__qualname__" | "__module__" | "__class__") {
                return Err(format!("class body overrides intrinsic {}", self.p.name(n)));
            }
            if self
                .a
                .has_hook(self.p, Place::ClassMember(c, n), "__set_name__")
            {
                return Err("class creation requires __set_name__".into());
            }
        }
        Ok(())
    }

    pub(super) fn construct(&self, c: Class) -> Result<(), String> {
        self.ordinary(c, &["__new__", "__del__"])?;
        if self.a.special(self.p, c, "__init__") == Resolution::Guarded {
            return Err("initializer is not definitely bound".into());
        }
        Ok(())
    }

    pub(super) fn direct_member(&self, c: Class, n: Symbol, op: Op) -> Result<(), String> {
        let (method, hook) = match op {
            Op::Set(_) => ("__setattr__", "__set__"),
            Op::Delete(_) => ("__delattr__", "__delete__"),
            _ => ("__getattribute__", "__get__"),
        };
        self.ordinary(c, &[method])?;
        let field = Place::Field(c, n);
        if matches!(op, Op::Get(_))
            && !self.a.initialized.contains(&field)
            && self.a.special(self.p, c, "__getattr__") != Resolution::Absent
        {
            return Err("missing member requires __getattr__ dispatch".into());
        }
        if !matches!(op, Op::Get(_)) {
            self.ordinary(c, &["__slots__"])?;
            if matches!(self.p.name(n), "__class__" | "__dict__") {
                return Err("replacement of object layout requires dynamic storage".into());
            }
        }
        for key in self.a.class_path(self.p, c, n) {
            if self.a.memory.get(&key).is_some_and(|fact| {
                fact.kinds.as_slice().is_none_or(|ks| {
                    ks.iter()
                        .any(|k| matches!(k, imre_analysis::Kind::Property(_)))
                })
            }) {
                return Err(format!("{} requires property dispatch", self.p.name(n)));
            }
            if self.a.has_hook(self.p, key, hook)
                || (!matches!(op, Op::Get(_))
                    && (self.a.has_hook(self.p, key, "__set__")
                        || self.a.has_hook(self.p, key, "__delete__")))
            {
                return Err(format!("{} requires descriptor dispatch", self.p.name(n)));
            }
        }
        Ok(())
    }
}
