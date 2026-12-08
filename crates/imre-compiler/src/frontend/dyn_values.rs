//! The admitted dynamic fallback: values whose class is not statically known travel
//! as one universal word (`Type::Dyn`) and are operated on through per-selector
//! dispatch stubs. Static resolution always comes first; every site that leaves the
//! static path asks `admit_dynamic`, which under `--strict` returns the refusal the
//! site produced before the fallback existed.

use ruff_text_size::Ranged;

use super::phase::{Kind, Result};
use super::{Checker, error};
use crate::modules::DynamicSite;

impl Checker<'_> {
    /// Whether a dynamic fallback may be used at `node`. Under `--strict` the answer
    /// is no and the caller reports its existing diagnostic unchanged. An admitted
    /// site is recorded on the graph with the refusal it replaces.
    pub(super) fn dynamic_fallback(&self, node: &impl Ranged, legacy: &'static str) -> bool {
        if self.graph.strict() {
            return false;
        }
        let prefix = &self.source[..usize::from(node.range().start())];
        let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        self.graph.dynamic_sites.borrow_mut().insert(DynamicSite {
            path: self.graph.modules[self.module].path.clone(),
            line,
            column,
            reason: legacy,
        });
        true
    }

    /// Returns Ok(()) when a dynamic fallback may be used at `node`; under `--strict`
    /// returns the diagnostic this site produced before stage 4.
    pub(super) fn admit_dynamic(
        &self,
        node: &impl Ranged,
        legacy: &'static str,
        kind: Kind,
    ) -> Result<(), String> {
        if self.dynamic_fallback(node, legacy) {
            Ok(())
        } else {
            Err(error(self.source, node, legacy).classify(kind))
        }
    }
}
