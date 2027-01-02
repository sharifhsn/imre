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
    Buffer,
}

/// Bound additional stack consumption, especially in recursive functions.
/// Conservative upper bounds include LP64 alignment and presence bits.
#[derive(Default)]
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn select(
        &mut self,
        inst: &crate::Inst,
        site: Site,
        a: &Analysis,
        types: &Types,
        slots: &BTreeMap<Place, Ty>,
    ) -> Allocation {
        let bytes = match inst.action {
            Action::Member(imre_analysis::Member::View(_))
                if matches!(types.get(inst.ty), Layout::DictView { identity: true, .. }) =>
            {
                8
            }
            Action::Iterator => {
                let Layout::Iterator { source, .. } = types.get(inst.ty) else {
                    return Allocation::Managed;
                };
                // A wide range needs three 16-byte integers plus a position.
                // Tuple and variant source values have no fixed upper bound.
                if source.inputs().iter().any(|&ty| {
                    matches!(
                        types.get(ty),
                        Layout::Tuple(_) | Layout::Slice(_) | Layout::Variant(_) | Layout::Step(_)
                    )
                }) {
                    return Allocation::Managed;
                }
                16usize.saturating_add(source.inputs().len().saturating_mul(56))
            }
            Action::New(class, _) => {
                let mut size = 8usize;
                for (&place, &ty) in slots {
                    if matches!(place,Place::Field(c,_) if c==class) {
                        let cost = match types.get(ty) {
                            Layout::Tuple(_)
                            | Layout::Slice(_)
                            | Layout::Variant(_)
                            | Layout::Step(_) => {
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

/// A bounded inline list with a checked spill for larger lengths.
/// A local buffer's owner equals the producing site. A caller-provided
/// buffer belongs to the unique call proven by lifetime analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    pub owner: Site,
    pub capacity: u32,
}

impl crate::Plan<'_> {
    pub fn result_buffer(&self, f: imre_ir::Func) -> Option<Buffer> {
        let root = self.analysis.frame(f).result.sites.only()?;
        let buf = *self.buffers.get(&root)?;
        (root.function == f && root != buf.owner).then_some(buf)
    }

    pub(super) fn buffer_candidate(&self, root: Site) -> Option<(Buffer, usize)> {
        let x = self.analysis.exposure.get(&root)?;
        if x.resized {
            return None;
        }
        let owner = if x.frame_local() {
            root
        } else {
            x.destination?
        };
        let inst = self.body(root.function).inst(root.value);
        let Layout::List(item) = self.types.get(inst.ty) else {
            return None;
        };
        if root != owner {
            let call = self.body(owner.function).inst(owner.value);
            if inst.ty != call.ty
                || self.body(root.function).result != inst.ty
                || !matches!(&call.action,Action::Direct(c) if c.callee==root.function)
            {
                return None;
            }
        }
        let width = match self.types.get(*item) {
            Layout::None | Layout::Bool | Layout::Erased => 1usize,
            Layout::Record(_)
            | Layout::Nullable(_)
            | Layout::Word
            | Layout::Float
            | Layout::List(_)
            | Layout::Set(_)
            | Layout::DictView { .. }
            | Layout::Dict(..) => 8,
            Layout::Integer | Layout::Text | Layout::Bytes => 16,
            _ => return None,
        };
        let capacity = match inst.action {
            Action::List => self
                .program
                .function(root.function)
                .body
                .args(root.value)
                .len()
                .max(1),
            Action::Sequence(op) if !op.in_place() => 512 / width,
            _ => return None,
        };
        let bytes = capacity.checked_mul(width)?;
        if bytes > 512 {
            return None;
        }
        Some((
            Buffer {
                owner,
                capacity: capacity as u32,
            },
            32 + bytes,
        ))
    }

    pub(super) fn place_buffers(&mut self, budgets: &mut [Budget]) {
        for &root in self.analysis.exposure.keys() {
            if let Some((buf, cost)) = self.buffer_candidate(root) {
                let b = &mut budgets[buf.owner.function.index()];
                if b.0 + cost > 4096 {
                    continue;
                }
                b.0 += cost;
                self.buffers.insert(root, buf);
                self.bodies[root.function.index()].as_mut().unwrap().values[root.value.index()]
                    .as_mut()
                    .unwrap()
                    .allocation = Allocation::Buffer;
            }
        }
    }
}
