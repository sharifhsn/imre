//! Late selection of backing storage for fixed-size allocations.
//! A frame slot is established once per invocation and reinitialized on
//! every visit to its definition. No slot is reused between live aliases.
use crate::{Action, Layout, Ty, Types};
use imre_analysis::{Analysis, Place, Site};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Allocation {
    /// This instruction does not directly allocate a record or cursor.
    #[default]
    None,
    Frame,
    Managed,
}

/// Bound additional stack consumption, especially in recursive functions.
/// Conservative upper bounds include LP64 alignment and presence bits.
#[derive(Default)]
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn select(
        &mut self,
        action: &Action,
        site: Site,
        a: &Analysis,
        types: &Types,
        slots: &BTreeMap<Place, Ty>,
    ) -> Allocation {
        let bytes = match *action {
            // A supported cursor has a range triple or one source pointer
            // and a word position. Larger sources need a separate decision.
            Action::Iterator => 64,
            Action::New(class, _) => {
                let mut size = 8usize;
                for (&place, &ty) in slots {
                    if matches!(place,Place::Field(c,_) if c==class) {
                        let cost = match types.get(ty) {
                            Layout::Tuple(_) | Layout::Variant(_) | Layout::Step(_) => {
                                return Allocation::Managed;
                            }
                            Layout::Range(_) => 56,
                            _ => 24,
                        };
                        size = size.saturating_add(cost);
                    }
                }
                size
            }
            _ => return Allocation::None,
        };
        if self.0.saturating_add(bytes) > 4096
            || !a.exposure.get(&site).is_some_and(|e| e.frame_local())
        {
            return Allocation::Managed;
        }
        self.0 += bytes;
        Allocation::Frame
    }
}
