use super::*;
use imre_analysis::{Kind, Property, PropertyMember, PropertySource};

impl Emit<'_> {
    fn name_storage(&self, id: Property, raw: &View) -> Option<String> {
        let info = self.p.analysis.properties.info(id);
        if !info.tracks_name() {
            None
        } else if info.unique {
            Some(format!("property_label_{}", id.index()))
        } else {
            Some(format!("({}).a3->value", raw.code))
        }
    }

    /// Class publication writes only the explicitly assigned name. The
    /// default comes from each descriptor's *own* getter until that point.
    pub(super) fn publish_name(&self, n: Symbol, arm: &View, rhs: String) -> String {
        if let Some(Kind::Property(id)) = self.layout(arm.ty).exact_kind()
            && let Some(slot) = self.name_storage(id, arm)
        {
            let label = u64::from(n.raw()) + 1;
            format!("(({slot}={label}),({rhs}))")
        } else {
            rhs
        }
    }

    fn property_name(
        &self,
        id: Property,
        raw: &View,
        render: impl Fn(Option<&str>) -> String,
    ) -> ResultC<String> {
        let mut expr = render(self.p.analysis.getter_name(self.p.program, id)?);
        if let Some(cell) = self.name_storage(id, raw) {
            for n in self.p.analysis.properties.info(id).names() {
                let label = u64::from(n.raw()) + 1;
                let selected = render(Some(self.p.program.name(n)));
                if selected != expr {
                    expr = format!("({cell}=={label}?({selected}):({expr}))");
                }
            }
        }
        Ok(expr)
    }

    fn property_field(&self, raw: &View, id: Property, part: Accessor) -> ResultC<View> {
        let shape = self.p.types.property_shape(id)?;
        let i = part.index();
        let ty = shape.fields[i];
        let code = if shape.payload.empty() {
            "0".into()
        } else {
            format!("({}).a{i}", raw.code)
        };
        Ok(View::new(ty, code))
    }

    pub(super) fn make_property(&self, id: Property, args: &[View]) -> ResultC<String> {
        let shape = self.p.types.property_shape(id)?;
        let info = self.p.analysis.properties.info(id);
        // Snapshot the source on the edit, before either copy is published
        // under a different name. Repeated allocations never share the cell.
        let inherited = info
            .parent()
            .and_then(|old| self.name_storage(old, &args[0]));
        let initialize = |rhs: String| {
            if info.unique
                && info.tracks_name()
                && let Some(input) = &inherited
            {
                return format!("((property_label_{}={input}),({rhs}))", id.index());
            }
            rhs
        };
        if shape.payload.empty() {
            return Ok(initialize("0".into()));
        }
        let mut parts = vec![];
        for field in Accessor::ALL {
            let i = field.index();
            let data = match self.p.analysis.properties.info(id).sources[i] {
                PropertySource::Empty => "0".into(),
                PropertySource::Previous(old) => self.property_field(&args[0], old, field)?.code,
                PropertySource::Argument(n) => args[n as usize + 1].code.clone(),
            };
            parts.push(data);
        }
        if let Some(cell) = shape.name_cell {
            let c = t(cell);
            let label = inherited.as_deref().unwrap_or("0");
            parts.push(format!("({{ {c} tmp=({c})atomic_heap(sizeof(*tmp)); tmp->value={label}; tmp->ready=true; tmp; }})"));
        }
        Ok(initialize(format!(
            "({}){{{}}}",
            t(shape.payload),
            parts.join(",")
        )))
    }

    pub(super) fn property_member(
        &self,
        member: PropertyMember,
        value: &View,
        dst: Ty,
    ) -> ResultC<String> {
        let ty = self.p.types.property_projection(value.ty, member)?;
        let kind = self.layout(value.ty).exact_kind();
        let field = match (kind, member) {
            (Some(Kind::Property(id)), PropertyMember::Accessor(part)) => {
                self.property_field(value, id, part)?
            }
            (Some(Kind::Property(id)), PropertyMember::Name) => {
                View::new(ty, self.property_name(id,value,|label| match label {
                    Some(name) => format!("(text){{{},{}}}",quoted(name),name.len()),
                    None => "(fail(&IM_AttributeError,\"'property' object has no attribute '__name__'\"),(text){NULL,0})".into(),
                })?)
            }
            (_, PropertyMember::Edit(_) | PropertyMember::Owner) => View::new(ty, &value.code),
            _ => return Err("invalid property projection".into()),
        };
        self.convert(&field, dst)
    }

    pub(super) fn property_access(
        &self,
        out: &mut String,
        owner: Class,
        key: Place,
        field: Accessor,
        dst: Ty,
    ) -> ResultC<String> {
        let raw = View::new(self.p.slot(key), slot(key));
        let Some(Kind::Property(id)) = self.layout(raw.ty).exact_kind() else {
            return Err("missing class property".into());
        };
        let accessor = self.property_field(&raw, id, field)?;
        if accessor.ty == Ty::NONE {
            let class = self.p.program.name(self.p.program.class(owner).qualname);
            let text = self.property_name(id, &raw, |label| {
                let name = label.map_or_else(String::new, |s| format!(" '{s}'"));
                quoted(&format!(
                    "property{name} of '{class}' object has no {}",
                    field.editor()
                ))
            })?;
            writeln!(out, " fail(&IM_AttributeError,{text});").unwrap();
        }
        self.convert(&accessor, dst)
    }
}
