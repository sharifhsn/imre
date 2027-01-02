//! Storage is proportional to the environments of the accessors. There
//! is no runtime property allocation unless repeated instances need a
//! shared, mutable name. A singleton's optional name uses a static slot.
//! Keep a logical type for each accessor even if the payload vanishes.
use crate::{Action, Inst, Layout, Plan, Ty, Types, selection::Selector};
use imre_analysis::{Kind, Place, Property, PropertyMember, PropertySource, Site};
use imre_ir::{Accessor, Builtin, Class, Op, Symbol};

#[derive(Clone, Copy, Debug)]
pub struct PropertyShape {
    pub fields: [Ty; 3],
    pub payload: Ty,
    /// Optional last member of the payload, shared by all live aliases.
    pub name_cell: Option<Ty>,
}

impl Types {
    pub fn property_shape(&self, id: Property) -> Result<PropertyShape, String> {
        self.properties
            .get(&id)
            .copied()
            .ok_or_else(|| "no storage for property".into())
    }

    pub fn property_projection(&self, source: Ty, member: PropertyMember) -> Result<Ty, String> {
        let &Layout::Target(kind, payload) = self.get(source) else {
            return Err("expected property".into());
        };
        let target = match (kind, member) {
            (Kind::Property(id), PropertyMember::Accessor(part)) => {
                return Ok(self.property_shape(id)?.fields[part.index()]);
            }
            (Kind::Property(id), PropertyMember::Edit(part)) => Kind::PropertyEditor(id, part),
            (Kind::Property(_), PropertyMember::Name) => return Ok(Ty::TEXT),
            (Kind::PropertyEditor(id, _), PropertyMember::Owner) => Kind::Property(id),
            _ => return Err("invalid property member".into()),
        };
        self.lookup(&Layout::Target(target, payload))
            .ok_or_else(|| "missing property projection".into())
    }
}

impl Selector<'_> {
    pub(super) fn property_type(&mut self, k: Kind, id: Property) -> Result<Ty, String> {
        if !self.types.properties.contains_key(&id) {
            let mut fields = [Ty::NONE; 3];
            for part in Accessor::ALL {
                let value = self.a.slot(Place::Accessor(id, part));
                if !matches!(value.kind(), Some(Kind::None | Kind::Function(_))) {
                    return Err("unstable property accessor".into());
                }
                fields[part.index()] = self.choose(&value)?;
            }
            let info = self.a.properties.info(id);
            let name_cell = (info.tracks_name() && !info.unique)
                .then(|| self.types.insert(Layout::Cell(Ty::WORD)));
            let payload = if name_cell.is_none()
                && fields
                    .iter()
                    .all(|&t| t == Ty::NONE || self.types.payload(t).empty())
            {
                Ty::ERASED
            } else {
                self.types
                    .insert(Layout::Tuple(fields.into_iter().chain(name_cell).collect()))
            };
            self.types.properties.insert(
                id,
                PropertyShape {
                    fields,
                    payload,
                    name_cell,
                },
            );
        }
        Ok(self
            .types
            .insert(Layout::Target(k, self.types.property_shape(id)?.payload)))
    }

    pub(super) fn property_action(
        &self,
        owner: Class,
        n: Symbol,
        field: Accessor,
    ) -> Result<Action, String> {
        let (slot, _) = self
            .a
            .property(self.p, owner, n)
            .ok_or("unstable property dispatch")?;
        self.ordinary(
            owner,
            match field {
                Accessor::Get => &["__getattribute__", "__getattr__"],
                Accessor::Set => &["__setattr__"],
                Accessor::Delete => &["__delattr__"],
            },
        )?;
        Ok(Action::PropertyAccess { owner, slot, field })
    }
}

impl Plan<'_> {
    pub(super) fn verify_property(&self, site: Site, input: Ty, inst: &Inst) -> Result<(), String> {
        let code = &self.program.function(site.function).body;
        let op = code.op(site.value);
        let kind = self
            .types
            .get(input)
            .exact_kind()
            .ok_or("unstable descriptor operand")?;
        let result = match inst.action {
            Action::MakeProperty(id) => {
                let info = self.analysis.properties.info(id);
                if info.site != site
                    || !matches!(op, Op::Call | Op::CallNamed(_))
                    || !matches!(
                        kind,
                        Kind::Native(Builtin::Property) | Kind::PropertyEditor(..)
                    )
                {
                    return Err("invalid property construction".into());
                }
                let shape = self.types.property_shape(id)?;
                if shape.name_cell.is_some() != (info.tracks_name() && !info.unique)
                    || shape
                        .name_cell
                        .is_some_and(|ty| !matches!(self.types.get(ty), Layout::Cell(Ty::WORD)))
                {
                    return Err("inconsistent property name capability".into());
                }
                for part in Accessor::ALL {
                    let i = part.index();
                    let actual = match info.sources[i] {
                        PropertySource::Empty => Ty::NONE,
                        PropertySource::Argument(index) => {
                            let v = *code
                                .args(site.value)
                                .get(index as usize + 1)
                                .ok_or("missing accessor input")?;
                            self.body(site.function).ty(v)
                        }
                        PropertySource::Previous(old) => {
                            if !matches!(kind,Kind::PropertyEditor(source,_) if old==source) {
                                return Err("property copy uses the wrong source".into());
                            }
                            self.types.property_shape(old)?.fields[i]
                        }
                    };
                    if actual != shape.fields[i] {
                        return Err("incompatible accessor environment".into());
                    }
                }
                self.types
                    .lookup(&Layout::Target(Kind::Property(id), shape.payload))
                    .ok_or("missing property result")?
            }
            Action::PropertyMember(member) => {
                if !matches!(op,Op::Get(n) if PropertyMember::resolve(kind,self.program.name(n))==Some(member))
                {
                    return Err("property member does not match access".into());
                }
                self.types.property_projection(input, member)?
            }
            Action::PropertyAccess { owner, slot, field } => {
                let Some((n, part)) = Accessor::selected(op) else {
                    return Err("missing accessor operation".into());
                };
                let (resolved, id) = self
                    .analysis
                    .property(self.program, owner, n)
                    .ok_or("lost descriptor binding")?;
                if kind != Kind::Record(owner)
                    || resolved != slot
                    || part != field
                    || !matches!(self.types.get(self.slot(slot)), Layout::Target(Kind::Property(k),_) if *k==id)
                {
                    return Err("incompatible property binding".into());
                }
                self.types.property_shape(id)?.fields[field.index()]
            }
            _ => unreachable!(),
        };
        self.types
            .bridge(result, inst.ty)
            .ok_or("unrepresentable property result")?;
        Ok(())
    }
}
