use super::{Obs, Solver};
use crate::{Fact, Kind, Place, PropertyMember, PropertySource as Source, Site};
use imre_ir::{Accessor, Builtin, Symbol};

impl Solver<'_> {
    pub(super) fn make_property(
        &mut self,
        site: Site,
        target: Kind,
        args: &[Fact],
        keywords: &[Symbol],
    ) -> Fact {
        let sources = match target {
            Kind::Native(Builtin::Property) => {
                let positional = args.len() - keywords.len();
                let mut fields = [Source::Empty; 4];
                if positional > fields.len() {
                    return self.unknown(site, "too many property arguments");
                }
                for (i, field) in fields.iter_mut().take(positional).enumerate() {
                    *field = Source::Argument(i as u32);
                }
                for (i, &key) in keywords.iter().enumerate() {
                    let name = self.p.name(key);
                    let Some(index) = ["fget", "fset", "fdel", "doc"]
                        .iter()
                        .position(|&s| s == name)
                    else {
                        return self.unknown(site, format!("unknown property argument {name}"));
                    };
                    if fields[index] != Source::Empty {
                        return self.unknown(site, format!("duplicate property argument {name}"));
                    }
                    fields[index] = Source::Argument((positional + i) as u32);
                }
                // The doc expression has run. Direct doc reflection needs
                // a separate capability and currently fails at that use.
                [fields[0], fields[1], fields[2]]
            }
            Kind::PropertyEditor(old, part) => {
                let [value] = args else {
                    return self.unknown(site, "property editor requires one function");
                };
                if !keywords.is_empty() {
                    return self.unknown(site, "property editor arguments are positional");
                }
                self.effect(Obs::Read(Place::PropertyName(old)));
                let mut from = [Source::Previous(old); 3];
                // A None replacement requests the old accessor, even when
                // that accessor is itself absent.
                if value.kind() != Some(Kind::None) {
                    from[part.index()] = Source::Argument(0);
                }
                from
            }
            _ => unreachable!(),
        };
        let Some(id) = self
            .out
            .properties
            .intern(site, self.current.block, sources)
        else {
            return self.unknown(site, "unstable property source selection");
        };
        for part in Accessor::ALL {
            let value = match sources[part.index()] {
                Source::Empty => Fact::of(Kind::None),
                Source::Argument(i) => args[i as usize].clone(),
                Source::Previous(old) => self.read(Place::Accessor(old, part)),
            };
            if value.bottom() {
                return value;
            }
            if !matches!(value.kind(), Some(Kind::Function(_) | Kind::None)) {
                return self.unknown(
                    site,
                    "property accessor requires a resolved function or None",
                );
            }
            self.write(Place::Accessor(id, part), &value);
        }
        self.effect(Obs::Allocate(site));
        Fact::of(Kind::Property(id))
    }

    pub(super) fn property_member(&mut self, kind: Kind, member: PropertyMember) -> Fact {
        match (kind, member) {
            (Kind::Property(id), PropertyMember::Accessor(part)) => {
                self.read(Place::Accessor(id, part))
            }
            (Kind::Property(id), PropertyMember::Edit(part)) => {
                Fact::of(Kind::PropertyEditor(id, part))
            }
            (Kind::Property(id), PropertyMember::Name) => {
                self.out.properties.observe(id);
                self.effect(Obs::Read(Place::PropertyName(id)));
                self.effect(Obs::Raise);
                Fact::of(Kind::Str)
            }
            (Kind::PropertyEditor(id, _), PropertyMember::Owner) => Fact::of(Kind::Property(id)),
            _ => unreachable!(),
        }
    }

    pub(super) fn accessor(
        &mut self,
        site: Site,
        instance: &Fact,
        name: Symbol,
        field: Accessor,
    ) -> Fact {
        let Some(Kind::Record(c)) = instance.kind() else {
            return self.unknown(site, "property lookup requires a concrete receiver");
        };
        let descriptor = self.raw_member(c, name);
        if descriptor.bottom() {
            return descriptor;
        }
        let Some(Kind::Property(id)) = descriptor.kind() else {
            return self.unknown(site, "property class binding changed during expansion");
        };
        let result = self.read(Place::Accessor(id, field));
        if result.has(Kind::None) {
            self.out.properties.observe(id);
            self.effect(Obs::Read(Place::PropertyName(id)));
            self.effect(Obs::Raise);
        }
        result
    }
}
