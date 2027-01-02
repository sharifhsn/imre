//! Immutable data supplied by the compilation target. A struct sequence
//! exposes one ordered field table to both positional and named access.
//! Names live in the program interner. No runtime map is needed.
use crate::{DataId, Names, Symbol};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constant {
    Integer(i64),
    Float(u64),
    Text(Symbol),
    Object(DataId),
}
#[derive(Clone, Debug)]
pub struct Data {
    pub sequence: bool,
    pub fields: Box<[(Symbol, Constant)]>,
}
impl Data {
    pub fn find(&self, name: Symbol) -> Option<(u32, Constant)> {
        self.fields
            .iter()
            .enumerate()
            .find_map(|(i, &(key, value))| (key == name).then_some((i as u32, value)))
    }
}
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    modules: BTreeMap<Symbol, DataId>,
    data: Vec<Data>,
}
// Source metadata for the native builtins module (CPython 3.14.5,
// Python/bltinmodule.c, distributed under licenses/CPython.txt).
const BUILTIN_TEXT: [(&str, &str); 3] = [
    ("__name__", "builtins"),
    ("__package__", ""),
    (
        "__doc__",
        "Built-in functions, types, exceptions, and other objects.

This module provides direct access to all 'built-in'
identifiers of Python; for example, builtins.len is
the full name for the built-in function len().

This module is not normally accessed explicitly by most
applications, but can be useful in modules that provide
objects with the same name as a built-in value, but in
which the built-in of that name is also needed.",
    ),
];

impl Catalog {
    pub fn builtin_text(name: &str) -> Option<&'static str> {
        BUILTIN_TEXT
            .into_iter()
            .find_map(|(n, text)| (n == name).then_some(text))
    }
    pub fn math(&mut self, names: &mut Names) {
        use std::f64::consts::{E, PI, TAU};
        let fields = [
            ("pi", PI),
            ("e", E),
            ("tau", TAU),
            ("inf", f64::INFINITY),
            ("nan", f64::NAN),
        ]
        .map(|(name, x)| (name, Constant::Float(x.to_bits())));
        let id = self.add(names, false, &fields);
        self.modules.insert(names.intern("math"), id);
    }
    pub fn builtins(&mut self, names: &mut Names) {
        let fields = BUILTIN_TEXT.map(|(name, text)| (name, Constant::Text(names.intern(text))));
        let id = self.add(names, false, &fields);
        self.modules.insert(names.intern("builtins"), id);
    }

    pub fn module(&self, module: Symbol) -> Option<DataId> {
        self.modules.get(&module).copied()
    }
    pub fn object(&self, id: DataId) -> &Data {
        &self.data[id.index()]
    }
    fn add(&mut self, names: &mut Names, sequence: bool, fields: &[(&str, Constant)]) -> DataId {
        let id = DataId::at(self.data.len());
        let fields = fields
            .iter()
            .map(|&(key, value)| (names.intern(key), value))
            .collect();
        self.data.push(Data { sequence, fields });
        id
    }

    fn version(&mut self, names: &mut Names, [major, minor, micro]: [i64; 3]) -> DataId {
        use Constant::{Integer, Text};
        let level = names.intern("final");
        self.add(
            names,
            true,
            &[
                ("major", Integer(major)),
                ("minor", Integer(minor)),
                ("micro", Integer(micro)),
                ("releaselevel", Text(level)),
                ("serial", Integer(0)),
            ],
        )
    }

    /// The language release and implementation version are distinct
    /// objects even on runtimes that assign them the same numbers.
    pub fn system(&mut self, names: &mut Names, platform: &str, release: [i64; 3]) {
        use Constant::{Integer, Object, Text};
        let version = self.version(names, release);
        let compiler = [
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
        ]
        .map(|v| v.parse().expect("numeric package version component"));
        let implementation_version = self.version(names, compiler);
        let imre = names.intern("imre");
        let implementation = self.add(
            names,
            false,
            &[
                ("name", Text(imre)),
                ("version", Object(implementation_version)),
                ("hexversion", Integer(hexversion(compiler))),
            ],
        );
        let platform = names.intern(platform);
        let endian = names.intern(if cfg!(target_endian = "little") {
            "little"
        } else {
            "big"
        });
        let module = names.intern("sys");
        let sys = self.add(
            names,
            false,
            &[
                ("platform", Text(platform)),
                ("byteorder", Text(endian)),
                ("maxsize", Integer(i64::MAX)),
                ("maxunicode", Integer(0x10ffff)),
                ("hexversion", Integer(hexversion(release))),
                ("version_info", Object(version)),
                ("implementation", Object(implementation)),
            ],
        );
        self.modules.insert(module, sys);
    }
}
fn hexversion([major, minor, micro]: [i64; 3]) -> i64 {
    (major << 24) | (minor << 16) | (micro << 8) | 0xf0
}
