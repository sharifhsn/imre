use super::Solver;
use crate::{Fact, Kind, Place, Resolution, Site};
use imre_ir::Protocol;

impl Solver<'_> {
    pub(super) fn special_method(&mut self, site: Site, op: Protocol, src: &Fact) -> Fact {
        if src.kind() == Some(Kind::Iterator)
            && self.out.stream(src).is_some()
            && let Some(method) = crate::FileMethod::named(op.members()[0])
        {
            return Fact {
                sites: src.sites.clone(),
                ..Fact::of(Kind::Member(crate::Member::File(method)))
            };
        }
        let p = self.p;
        let Some(kinds) = src.kinds.as_slice() else {
            return Fact::unknown();
        };
        let mut result = Fact::default();
        for &kind in kinds {
            if kind == Kind::None {
                continue;
            }
            let Kind::Record(class) = kind else {
                return self.unknown(site, format!("unresolved {op:?} protocol on {kind:?}"));
            };
            for &name in op.members().iter().chain(op.prerequisite().iter()) {
                if let Some(n) = p.names.find(name) {
                    for key in self.out.class_path(p, class, n) {
                        self.read(key);
                    }
                }
            }
            match self.out.protocol(p, class, op) {
                Resolution::Fixed(Place::ClassMember(_, name)) => {
                    let value = self.class_member(class, name, Some(src));
                    result.join(&value, false, self.out.policy.wrap());
                }
                Resolution::Absent => continue,
                _ => {
                    return self.unknown(
                        site,
                        format!("unstable {op:?} binding on {}", p.name(p.class(class).name)),
                    );
                }
            }
        }
        result
    }
}
