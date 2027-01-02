//! A call can select a different native implementation without creating
//! another Python callable. Declaration identity owns defaults and lexical
//! metadata. Function versions own separate flow facts and physical ABIs.
use crate::{Func, Op, Program, Value};
use std::collections::BTreeMap;

#[derive(Clone, Default, Debug)]
pub struct Versions {
    definitions: BTreeMap<Func, Func>,
    /// Source callable is part of the key. A polymorphic call may have
    /// several implementations at the same instruction.
    routes: BTreeMap<Func, BTreeMap<(Value, Func), Func>>,
}

impl Versions {
    pub fn iter(&self) -> impl Iterator<Item = (Func, Func)> + '_ {
        self.definitions.iter().map(|(&v, &d)| (v, d))
    }
    pub fn definition(&self, version: Func) -> Func {
        self.definitions.get(&version).copied().unwrap_or(version)
    }
    pub fn resolve(&self, caller: Func, site: Value, definition: Func) -> Func {
        self.routes
            .get(&caller)
            .and_then(|m| m.get(&(site, definition)))
            .copied()
            .unwrap_or(definition)
    }
    pub fn select(&mut self, caller: Func, site: Value, version: Func) {
        let definition = self.definition(version);
        self.routes
            .entry(caller)
            .or_default()
            .insert((site, definition), version);
    }

    pub(super) fn verify(&self, p: &Program) -> Result<(), String> {
        for (version, source) in self.iter() {
            if version.index() >= p.functions.len()
                || source >= version
                || self.definition(source) != source
            {
                return Err("invalid function version identity".into());
            }
            let v = p.function(version);
            let d = p.function(source);
            if v.name != d.name
                || v.file != d.file
                || v.params != d.params
                || v.defaults != d.defaults
                || v.captures != d.captures
                || v.body.is_generator() != d.body.is_generator()
            {
                return Err("version and source signatures differ".into());
            }
        }
        for &caller in self.routes.keys() {
            let fun = p
                .functions
                .get(caller.index())
                .ok_or("missing version caller")?;
            self.check_caller(p, caller, &fun.body)?;
        }
        Ok(())
    }
    pub(super) fn remap_caller(&mut self, caller: Func, ids: &[Option<Value>]) {
        if let Some(routes) = self.routes.get_mut(&caller) {
            *routes = std::mem::take(routes)
                .into_iter()
                .filter_map(|((v, f), target)| ids[v.index()].map(|new| ((new, f), target)))
                .collect();
        }
    }
    pub(super) fn check_caller(
        &self,
        p: &Program,
        caller: Func,
        body: &crate::Body,
    ) -> Result<(), String> {
        if let Some(routes) = self.routes.get(&caller) {
            for (&(site, definition), &version) in routes {
                self.check_route(p, body, site, definition, version)?;
            }
        }
        Ok(())
    }
    pub(super) fn check_route(
        &self,
        p: &Program,
        body: &crate::Body,
        site: Value,
        definition: Func,
        version: Func,
    ) -> Result<(), String> {
        if version.index() >= p.functions.len()
            || definition != self.definition(version)
            || site.index() >= body.values().len()
            || !matches!(body.op(site), Op::Call | Op::CallNamed(_))
        {
            return Err("invalid specialized call edge".into());
        }
        Ok(())
    }
}

impl Program {
    /// Share the verified body until a transformation replaces one version.
    /// Outgoing specializations remain valid until an edge is redirected.
    pub fn fork_function(&mut self, source: Func) -> Func {
        let version = Func::at(self.functions.len());
        let definition = self.versions.definition(source);
        self.functions.push(self.function(source).clone());
        self.versions.definitions.insert(version, definition);
        if let Some(routes) = self.versions.routes.get(&source).cloned() {
            self.versions.routes.insert(version, routes);
        }
        version
    }
}
