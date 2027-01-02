//! Late selection of backing storage for fixed-size allocations.
//! A frame slot is established once per invocation and reinitialized on
//! every visit to its definition. No slot is reused between live aliases.
use crate::{Action, Layout, Ty, Types};
use imre_analysis::{Analysis, Place, RecordRegion, Site};
use imre_ir::{Class, Func};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Allocation {
    /// This instruction does not directly allocate a record or cursor.
    #[default]
    None,
    Frame,
    Managed,
    Buffer,
    /// The header and exact runtime extent share one managed allocation.
    /// The list may escape and be mutated, but no alias resizes it.
    Packed,
    Region,
}

/// Bound additional stack consumption, especially in recursive functions.
/// Conservative upper bounds include LP64 alignment and presence bits.
#[derive(Default)]
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn reserve(&mut self, bytes: usize) -> bool {
        if self.0.saturating_add(bytes) > 4096 {
            return false;
        }
        self.0 += bytes;
        true
    }

    pub(super) fn select(
        &mut self,
        inst: &crate::Inst,
        site: Site,
        a: &Analysis,
        types: &Types,
        slots: &BTreeMap<Place, Ty>,
    ) -> Allocation {
        let bytes = match inst.action {
            Action::MakeProperty(id)
                if types
                    .property_shape(id)
                    .is_ok_and(|s| s.name_cell.is_some()) =>
            {
                return Allocation::Managed;
            }
            Action::Member(imre_analysis::Member::View(_))
                if matches!(types.get(inst.ty), Layout::DictView { identity: true, .. }) =>
            {
                8
            }
            Action::Member(imre_analysis::Member::Span(_))
                if matches!(
                    types.get(inst.ty),
                    Layout::Iterator {
                        source: crate::Traversal::Parts(_),
                        ..
                    }
                ) =>
            {
                64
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
                        Layout::Tuple(_)
                            | Layout::Slice(_)
                            | Layout::Variant(_)
                            | Layout::Step { .. }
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
                            | Layout::Step { .. } => {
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
        if !a.exposure.get(&site).is_some_and(|e| e.frame_local()) || !self.reserve(bytes) {
            return Allocation::Managed;
        }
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

    /// A fresh list with its entire extent known before writing any
    /// elements. List builders have a hint, not an exact final length.
    fn exact_list(&self, root: Site) -> Option<&crate::Inst> {
        let exposure = self.analysis.exposure.get(&root)?;
        if root != Site::new(root.function, root.value) || exposure.resized || exposure.unknown {
            return None;
        }
        let fact = self.analysis.value(root);
        if fact.kind() != Some(imre_analysis::Kind::List) || fact.sites.only() != Some(root) {
            return None;
        }
        let inst = self.body(root.function).inst(root.value);
        match inst.action {
            Action::List => Some(inst),
            Action::Section(ref section)
                if matches!(
                    **section,
                    imre_analysis::Section::List | imre_analysis::Section::Arguments
                ) =>
            {
                Some(inst)
            }
            Action::Sequence(op) if !op.in_place() => Some(inst),
            _ => None,
        }
    }
    pub(super) fn packed_candidate(&self, root: Site) -> bool {
        self.exact_list(root).is_some_and(|inst| {
            matches!(
                self.types.get(inst.ty),
                Layout::List(_, crate::Extent::Resizable | crate::Extent::Narrow(_))
            )
        })
    }
    pub(super) fn buffer_candidate(&self, root: Site) -> Option<(Buffer, usize)> {
        let inst = self.exact_list(root)?;
        let x = self.analysis.exposure.get(&root)?;
        let owner = if x.frame_local() {
            root
        } else {
            x.destination?
        };
        let Layout::List(item, extent) = self.types.get(inst.ty) else {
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
        let width = match extent {
            crate::Extent::Narrow(storage) => storage.bytes(),
            _ => self.types.list_width(*item)?,
        };
        let capacity = match inst.action {
            Action::List => self
                .program
                .function(root.function)
                .body
                .args(root.value)
                .len()
                .max(1),
            Action::Sequence(_) | Action::Section(_) => 512 / width,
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
            let placement = if let Some((buf, cost)) = self.buffer_candidate(root)
                && budgets[buf.owner.function.index()].reserve(cost)
            {
                self.buffers.insert(root, buf);
                Allocation::Buffer
            } else if self.packed_candidate(root) {
                Allocation::Packed
            } else {
                continue;
            };
            self.bodies[root.function.index()].as_mut().unwrap().values[root.value.index()]
                .as_mut()
                .unwrap()
                .allocation = placement;
        }
    }
}

impl Types {
    /// Width of an array entry in the target ABI. Larger products stay
    /// behind the checked allocation path until we compute their padding.
    pub(crate) fn list_width(&self, item: Ty) -> Option<usize> {
        Some(match self.get(item) {
            Layout::None | Layout::Bool | Layout::Erased => 1usize,
            Layout::Record(_)
            | Layout::Nullable(_)
            | Layout::Word
            | Layout::Float
            | Layout::List(..)
            | Layout::Set(_)
            | Layout::DictView { .. }
            | Layout::Dict(..) => 8,
            Layout::Integer | Layout::Text | Layout::Bytes | Layout::Complex => 16,
            _ => return None,
        })
    }
}
impl crate::Extent {
    pub(crate) fn select(
        p: &imre_ir::Program,
        a: &Analysis,
        sites: &[Site],
        width: Option<usize>,
    ) -> Self {
        let (Some(&first), Some(width)) = (sites.first(), width) else {
            return Self::Resizable;
        };
        let count = |s: Site| {
            let body = &p.function(s.function).body;
            if body.op(s.value) != imre_ir::Op::List {
                return None;
            }
            let len = u32::try_from(body.args(s.value).len()).ok()?;
            let fact = a.value(s);
            if fact.sites.only() != Some(s) || a.stable_length(fact)?.single()? != i64::from(len) {
                return None;
            }
            Some(len)
        };
        match count(first) {
            Some(n)
                if n > 0
                    && n as usize <= 512 / width
                    && sites[1..].iter().all(|&s| count(s) == Some(n)) =>
            {
                Self::Inline(n)
            }
            _ => Self::Resizable,
        }
    }
}

/// A typed region starts with a fixed stack budget, then grows in
/// nonmoving slabs. All capacities are measured in complete records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub proof: RecordRegion,
    pub width: usize,
    pub inline: usize,
    pub slab: usize,
}

impl crate::Plan<'_> {
    pub fn region_for(&self, builder: Func) -> Option<Class> {
        self.regions
            .iter()
            .find_map(|(&c, r)| r.proof.builders.contains(&builder).then_some(c))
    }

    /// The backing allocator does not participate in root tracing. Reject
    /// *any* layout that might contain an external managed reference, even
    /// if the logical values have safe lifetimes. Width bounds include
    /// flags after the fields and worst-case LP64 padding.
    fn region_candidate(&self, proof: RecordRegion) -> Option<Region> {
        let c = proof.class;
        let mut fields = 0usize;
        let mut flags = 0usize;
        for (&slot, &ty) in &self.slots {
            if !matches!(slot, Place::Field(class, _) if class == c) {
                continue;
            }
            match self.types.get(ty) {
                Layout::Record(class) | Layout::Nullable(class) if *class == c => (),
                Layout::Bool | Layout::Float | Layout::Word | Layout::None => (),
                _ => return None,
            }
            fields += 1;
            flags += usize::from(self.needs_flag(slot));
        }
        let width = 8 * (fields + flags.div_ceil(8)).max(1);
        if width > 1024 {
            return None;
        }
        for s in &proof.roots {
            let inst = self.body(s.function).inst(s.value);
            if !matches!(&inst.action, Action::New(class, Some(_)) if *class == c)
                || self.types.get(inst.ty) != &Layout::Record(c)
                || !matches!(inst.allocation, Allocation::Managed | Allocation::Region)
            {
                return None;
            }
        }
        for s in &proof.calls {
            let inst = self.body(s.function).inst(s.value);
            if !matches!(&inst.action, Action::Direct(call)
                if proof.builders.contains(&call.callee)
                    && self.analysis.frame(s.function).calls[&s.value].as_slice() == std::slice::from_ref(call))
            {
                return None;
            }
        }
        Some(Region {
            proof,
            width,
            inline: (1024 / width).min(64),
            slab: (4096 / width).min(256),
        })
    }

    pub(super) fn place_regions(&mut self, budgets: &mut [Budget], proofs: Vec<RecordRegion>) {
        for proof in proofs {
            let Some(region) = self.region_candidate(proof) else {
                continue;
            };
            let cost = region.width * region.inline + 24;
            if region
                .proof
                .owners
                .iter()
                .any(|f| budgets[f.index()].0 + cost > 4096)
            {
                continue;
            }
            for f in &region.proof.owners {
                budgets[f.index()].0 += cost;
            }
            for s in &region.proof.roots {
                self.bodies[s.function.index()].as_mut().unwrap().values[s.value.index()]
                    .as_mut()
                    .unwrap()
                    .allocation = Allocation::Region;
            }
            self.regions.insert(region.proof.class, region);
        }
    }

    pub(super) fn regions_valid(&self, proofs: Vec<RecordRegion>) -> bool {
        if self.regions.is_empty() {
            return true;
        }
        // Re-derive the semantic certificate. Verify roots in both
        // directions; a missed edge would leave a dangling hidden ABI.
        let mut matched = 0;
        for proof in proofs {
            let Some(region) = self.regions.get(&proof.class) else {
                continue;
            };
            if self.region_candidate(proof).as_ref() != Some(region)
                || region
                    .proof
                    .roots
                    .iter()
                    .any(|s| self.body(s.function).inst(s.value).allocation != Allocation::Region)
            {
                return false;
            }
            matched += 1;
        }
        matched == self.regions.len()
    }
}
