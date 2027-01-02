use super::Solver;
use crate::{Fact, Interval, Kind, Place, Projection, Site};
use imre_ir::{Constant, DataId, Symbol};

impl Solver<'_> {
    fn scalar(&self, value: Constant) -> Fact {
        match value {
            Constant::Integer(i) => Fact::int(Interval::point(i)),
            Constant::Text(s) => Fact {
                literal: Some(crate::Literal::Text(s)),
                ..Fact::of(Kind::Str)
            },
            Constant::Object(id) => Fact::of(Kind::Namespace(id)),
        }
    }
    pub(super) fn static_field(&mut self, site: Site, id: DataId, name: Symbol) -> Option<Fact> {
        let p = self.p;
        let (_, value) = p.catalog.object(id).find(name)?;
        self.out
            .projections
            .insert(site, Projection::Constant(value));
        if let Constant::Object(key) = value {
            let record = p.catalog.object(key);
            if record.sequence {
                for (i, &(_, v)) in record.fields.iter().enumerate() {
                    let item = self.scalar(v);
                    self.write(Place::Component(site, i as u32), &item);
                    self.write(Place::Element(site), &item);
                }
                return Some(Fact::object(Kind::Tuple(record.fields.len() as u32), site));
            }
        }
        Some(self.scalar(value))
    }

    pub(super) fn named_index(&mut self, site: Site, src: &Fact, name: Symbol) -> Option<Fact> {
        let mut index = None;
        for root in src.sites.as_slice()? {
            let Projection::Constant(Constant::Object(key)) = self.out.projections.get(root)?
            else {
                return None;
            };
            let record = self.p.catalog.object(*key);
            let (position, _) = record.find(name)?;
            if !record.sequence || index.replace(position).is_some_and(|i| i != position) {
                return None;
            }
        }
        let index = index?;
        self.out
            .projections
            .insert(site, Projection::Element(index));
        Some(self.each(src, |s| Place::Component(s, index)))
    }
}
