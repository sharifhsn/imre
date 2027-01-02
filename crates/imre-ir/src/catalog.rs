//! Immutable data supplied by the compilation target. A struct sequence
//! exposes one ordered field table to both positional and named access.
//! Names live in the program interner. No runtime map is needed.
use crate::{DataId, Names, Symbol};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constant {
    Integer(i64),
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
impl Catalog {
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
