//! Validate the export policy after closure of memory and call effects.
//! A literal in the source is insufficient evidence for the value of
//! __all__ at an import through an alias or a module cycle.

use super::{Analysis, Kind, Observation, Place};
use imre_ir::{Module, Op, Program};

impl Analysis {
    pub(crate) fn validate_exports(&self, p: &Program, source: Module) -> Result<(), &'static str> {
        let field = |name| p.names.find(name).map(|n| Place::Global(source.file, n));
        if field("__getattr__").is_some_and(|slot| self.memory.contains_key(&slot)) {
            return Err("wildcard import with a module attribute hook");
        }
        let all = field("__all__");
        let Some(order) = &p.star_sources[&source.file] else {
            if all.is_some_and(|slot| self.memory.contains_key(&slot)) {
                return Err("wildcard import requires a stable __all__ sequence");
            }
            return Ok(());
        };
        let invalid = "wildcard import cannot prove the active __all__ declaration";
        let all = all.ok_or(invalid)?;
        let value = self.memory.get(&all).ok_or(invalid)?;
        let site = value.sites.only().ok_or(invalid)?;
        if site.function != source.init
            || self.deleted.contains(&all)
            || self
                .calls
                .component(source.init)
                .is_none_or(|g| self.calls.order[g.index()].recursive)
        {
            return Err(invalid);
        }
        let body = &p.function(source.init).body;
        match (body.op(site.value), value.kind()) {
            (Op::Tuple, Some(Kind::Tuple(_))) => (),
            (Op::List, Some(Kind::List)) => {
                // The source assignment has a single target. If a client
                // reads that list, require the shared mutation proofs,
                // including in-place edits that preserve length.
                if self
                    .frame(Program::ENTRY)
                    .effects
                    .contains(&Observation::Read(all))
                    && (self.stable_length(value).is_none()
                        || self.element_writers.contains_key(&site)
                        || self.deleted.contains(&Place::Element(site)))
                {
                    return Err("wildcard import exposes a mutable __all__ sequence");
                }
            }
            _ => return Err(invalid),
        }
        let items = body.args(site.value);
        if items.len() != order.len()
            || !items
                .iter()
                .zip(order)
                .all(|(&v, &name)| body.op(v) == Op::Str(name))
        {
            return Err(invalid);
        }
        Ok(())
    }
}
