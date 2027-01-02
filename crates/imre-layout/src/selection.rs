use crate::{Layout, Traversal, Ty, Types};
use imre_analysis::{Analysis, Fact, Kind, Place, Site};
use imre_ir::Program;
use std::collections::{BTreeMap, BTreeSet};

/// Equate storage for *aliased aggregates* across arguments, returns, heap
/// slots and SSA joins. A local scalar copy is free to pick another ABI.
#[derive(Default)]
struct Groups {
    parent: BTreeMap<Site, Site>,
    members: BTreeMap<Site, Vec<Site>>,
}

impl Groups {
    fn root(&self, mut s: Site) -> Site {
        while let Some(&p) = self.parent.get(&s) {
            s = p;
        }
        s
    }
    fn build(a: &Analysis) -> Self {
        let mut this = Groups::default();
        let mut sites = BTreeSet::new();
        for fact in a.memory.values().chain(
            a.frames
                .iter()
                .flat_map(|f| f.values.iter().chain([&f.result])),
        ) {
            let Some(ids) = fact.sites.as_slice() else {
                continue;
            };
            for (i, &left) in ids.iter().enumerate() {
                let Some(k) = a.value(left).kind() else {
                    continue;
                };
                if !matches!(
                    k,
                    Kind::Cell
                        | Kind::Object
                        | Kind::Tuple(_)
                        | Kind::Slice
                        | Kind::List
                        | Kind::Set
                        | Kind::Dict
                        | Kind::DictView(_)
                        | Kind::Range
                        | Kind::Iterator
                ) {
                    continue;
                }
                sites.insert(left);
                for &right in &ids[..i] {
                    if a.value(right).kind() != Some(k) {
                        continue;
                    }
                    let x = this.root(left);
                    let y = this.root(right);
                    if x != y {
                        this.parent.insert(x.max(y), x.min(y));
                    }
                }
            }
        }
        for site in sites {
            this.members.entry(this.root(site)).or_default().push(site);
        }
        this
    }

    fn members(&self, s: Site) -> &[Site] {
        self.members.get(&self.root(s)).map_or(&[], Vec::as_slice)
    }
}

pub(super) struct Selector<'a> {
    pub p: &'a Program,
    pub a: &'a Analysis,
    pub types: Types,
    groups: Groups,
    aggregates: BTreeMap<Site, Ty>,
    active: BTreeSet<Site>,
}

impl<'a> Selector<'a> {
    pub fn new(p: &'a Program, a: &'a Analysis) -> Self {
        Self {
            p,
            a,
            types: Types::default(),
            groups: Groups::build(a),
            aggregates: BTreeMap::new(),
            active: BTreeSet::new(),
        }
    }

    pub fn choose(&mut self, fact: &Fact) -> Result<Ty, String> {
        let kinds = fact
            .kinds
            .as_slice()
            .ok_or("unbounded value alternatives")?;
        match kinds {
            [] => Err("unresolved value".into()),
            [k] => self.single(fact, *k),
            [Kind::None, Kind::Record(c)] => {
                self.types.insert(Layout::Record(*c));
                Ok(self.types.insert(Layout::Nullable(*c)))
            }
            _ => {
                let mut tags = Vec::with_capacity(kinds.len());
                for &k in kinds {
                    tags.push((k, self.single(fact, k)?));
                }
                Ok(self.types.insert(Layout::Variant(tags)))
            }
        }
    }

    /// A single capture can be the environment argument itself. Do not
    /// recurse through arbitrary callable or aggregate layouts. A cycle
    /// needs a named pointer and must never depend on traversal order.
    fn single_capture(&self, f: imre_ir::Func) -> Option<Fact> {
        let def = self.p.function(f);
        let [name] = def.captures.as_slice() else {
            return None;
        };
        if !def.defaults.is_empty() || self.a.observed_functions.contains(&f) {
            return None;
        }
        let capture = self.a.slot(Place::Capture(f, *name));
        let first = *capture.sites.as_slice()?.first()?;
        for &site in self.groups.members(self.groups.root(first)) {
            if !matches!(
                self.a.slot(Place::Cell(site)).kind(),
                Some(
                    Kind::Int
                        | Kind::Float
                        | Kind::Str
                        | Kind::Bytes
                        | Kind::Bool
                        | Kind::None
                        | Kind::Record(_)
                )
            ) {
                return None;
            }
        }
        Some(capture)
    }

    fn environment(&mut self, f: imre_ir::Func) -> Result<Ty, String> {
        if !self.a.needs_environment(self.p, f) {
            return Ok(Ty::ERASED);
        }
        if let Some(&ty) = self.types.direct_env.get(&f) {
            return Ok(ty);
        }
        if let Some(capture) = self.single_capture(f) {
            let ty = self.choose(&capture)?;
            self.types.direct_env.insert(f, ty);
            return Ok(ty);
        }
        Ok(self.types.insert(Layout::Environment(f)))
    }
    pub(super) fn method(&mut self, f: imre_ir::Func, c: imre_ir::Class) -> Result<Ty, String> {
        let receiver = self.types.insert(Layout::Record(c));
        let env = self.environment(f)?;
        let payload = if env.empty() {
            receiver
        } else {
            self.types.insert(Layout::Bound { receiver, env })
        };
        Ok(self
            .types
            .insert(Layout::Target(Kind::Method(f, c), payload)))
    }

    fn single(&mut self, fact: &Fact, k: Kind) -> Result<Ty, String> {
        let ty = match k {
            Kind::None => Ty::NONE,
            Kind::Unbound => Ty::UNBOUND,
            Kind::Bool => Ty::BOOL,
            Kind::Int => {
                if self.a.policy.wrap() || fact.interval.word() {
                    Ty::WORD
                } else {
                    Ty::INTEGER
                }
            }
            Kind::Float => Ty::FLOAT,
            Kind::Complex => Ty::COMPLEX,
            Kind::Handle(h) => {
                if let imre_ir::native::Handle::Node(c) | imre_ir::native::Handle::Family(c) = h {
                    self.types
                        .syntax
                        .insert(c, self.p.syntax_kind(c).ok_or("missing native class")?);
                }
                if let imre_ir::native::Handle::Items(c) = h
                    && self.types.syntax_items.is_none()
                {
                    let items = fact.syntax_values(
                        c,
                        imre_ir::syntax::Domain::list_item(),
                        self.a.policy.wrap(),
                    );
                    self.types.syntax_items = Some(self.choose(&items)?);
                }
                self.types.insert(Layout::Handle(h))
            }
            Kind::Str => Ty::TEXT,
            Kind::Bytes => Ty::BYTES,
            Kind::Exception => Ty::EXCEPTION,
            Kind::Argv => Ty::ARGV,
            Kind::Record(c) => self.types.insert(Layout::Record(c)),
            Kind::Method(f, c) => self.method(f, c)?,
            Kind::Property(id) | Kind::PropertyEditor(id, _) => self.property_type(k, id)?,
            Kind::Function(f)
            | Kind::ClassMethod(f)
            | Kind::StaticMethod(f)
            | Kind::BoundClass(f, _) => {
                if let Kind::BoundClass(_, c) = k {
                    self.types
                        .insert(Layout::Target(Kind::Class(c), Ty::ERASED));
                }
                let env = self.environment(f)?;
                self.types.insert(Layout::Target(k, env))
            }
            Kind::Object => {
                // Bare sentinel values carry no fields. An identity can be
                // erased only for an entire connected group of aliases.
                let erase = fact.sites.as_slice().is_some_and(|sites| {
                    !sites.is_empty()
                        && sites.iter().all(|&s| {
                            self.a.value(s).kind() == Some(k)
                                && self.groups.members(s).iter().all(|root| {
                                    self.a
                                        .exposure
                                        .get(root)
                                        .is_some_and(|e| !e.identity && !e.unknown && !e.stored)
                                })
                        })
                });
                self.types
                    .insert(Layout::Target(k, if erase { Ty::ERASED } else { Ty::WORD }))
            }
            Kind::SyntaxType(_) => self.types.insert(Layout::Target(k, Ty::WORD)),
            Kind::ExceptionType => self.types.insert(Layout::Target(k, Ty::ERROR_TOKEN)),
            Kind::Implicit(_)
            | Kind::Traceback
            | Kind::Ellipsis
            | Kind::NotImplemented
            | Kind::Module(_)
            | Kind::ModuleRegistry
            | Kind::Native(_)
            | Kind::Namespace(_)
            | Kind::Class(_) => self.types.insert(Layout::Target(k, Ty::ERASED)),
            Kind::Member(imre_analysis::Member::Span(method)) => self
                .types
                .insert(Layout::Target(k, Ty::span_receiver(method))),
            Kind::Range
            | Kind::Cell
            | Kind::Iterator
            | Kind::Tuple(_)
            | Kind::Slice
            | Kind::List
            | Kind::Set
            | Kind::Dict
            | Kind::DictView(_)
            | Kind::Step
            | Kind::Member(_) => {
                let sites = fact.sites.as_slice().ok_or("unbounded storage roots")?;
                let root = sites
                    .iter()
                    .copied()
                    .find(|&s| {
                        let candidate = self.a.value(s).kind();
                        match k {
                            Kind::Step => candidate == Some(Kind::Iterator),
                            Kind::Member(
                                imre_analysis::Member::Cursor(_) | imre_analysis::Member::File(_),
                            ) => candidate == Some(Kind::Iterator),
                            Kind::Member(_) => {
                                matches!(candidate, Some(Kind::Set | Kind::Dict | Kind::List))
                            }
                            _ => candidate == Some(k),
                        }
                    })
                    .ok_or_else(|| format!("no allocation root for {k:?}"))?;
                let base = self.aggregate(self.groups.root(root))?;
                if k == Kind::Step {
                    let Layout::Iterator { item, .. } = self.types.get(base) else {
                        return Err("step of non-iterator".into());
                    };
                    self.types.insert(Layout::Step {
                        item: *item,
                        completion: Ty::NONE,
                    })
                } else {
                    base
                }
            }
        };
        Ok(ty)
    }

    fn slot_type(&mut self, root: Site, slot: impl Fn(Site) -> Place) -> Result<Ty, String> {
        let mut combined = Fact::default();
        for &member in self.groups.members(root) {
            if let Some(f) = self.a.memory.get(&slot(member)) {
                combined.join(f, false, self.a.policy.wrap());
            }
        }
        if combined.bottom() {
            return Ok(Ty::ERASED);
        }
        self.choose(&combined)
    }

    /// Every call of a generator version has one ABI, including when
    /// only some sites observe the class of the cursor.
    pub(super) fn generator(&mut self, f: imre_ir::Func) -> Result<(Ty, Ty), String> {
        let output = self.a.slot(Place::Yielded(f));
        let item = if output.bottom() {
            Ty::ERASED
        } else {
            self.choose(&output)?
        };
        self.types.insert(Layout::Step {
            item,
            completion: Ty::NONE,
        });
        let ty = self.types.insert(Layout::Iterator {
            source: Traversal::Generator(f),
            item,
            class: Some(imre_analysis::ClassShape::Fixed(Kind::Implicit(
                imre_analysis::Implicit::Generator,
            ))),
        });
        Ok((ty, item))
    }

    fn aggregate(&mut self, root: Site) -> Result<Ty, String> {
        if let Some(&ty) = self.aggregates.get(&root) {
            return Ok(ty);
        }
        if !self.active.insert(root) {
            return Err("self-referential container requires a named recursive layout".into());
        }
        let layout = match self.a.value(root).kind() {
            Some(Kind::Slice) => {
                let fields = (0..3)
                    .map(|i| self.slot_type(root, |s| Place::Component(s, i)))
                    .collect::<Result<Vec<_>, _>>()?;
                Layout::Slice(fields)
            }
            Some(Kind::Tuple(n)) => {
                let parts = (0..n)
                    .map(|i| self.slot_type(root, |s| Place::Component(s, i)))
                    .collect::<Result<Vec<_>, _>>()?;
                Layout::Tuple(parts)
            }
            Some(Kind::Cell) => {
                let ty = self.slot_type(root, Place::Cell)?;
                if self
                    .groups
                    .members(root)
                    .iter()
                    .all(|s| self.a.immutable_cells.contains_key(s))
                {
                    Layout::Frozen(ty)
                } else {
                    Layout::Cell(ty)
                }
            }
            Some(Kind::List) => {
                let item = self.slot_type(root, Place::Element)?;
                let extent = crate::Extent::select(
                    self.p,
                    self.a,
                    self.groups.members(root),
                    self.types.list_width(item),
                );
                let extent = if item == Ty::WORD && extent == crate::Extent::Resizable {
                    crate::WordStorage::select(self.p, self.a, self.groups.members(root))
                        .map_or(extent, crate::Extent::Narrow)
                } else {
                    extent
                };
                Layout::List(item, extent)
            }
            Some(Kind::Set) => Layout::Set(self.slot_type(root, Place::Element)?),
            Some(Kind::Dict) => Layout::Dict(
                self.slot_type(root, Place::Key)?,
                self.slot_type(root, Place::Element)?,
                if self
                    .groups
                    .members(root)
                    .iter()
                    .any(|s| self.a.ordered.contains(s))
                {
                    crate::Order::Insertion
                } else {
                    crate::Order::Unobserved
                },
            ),
            Some(Kind::DictView(projection)) => Layout::DictView {
                table: self.slot_type(root, Place::IteratorSource)?,
                projection,
                item: self.slot_type(root, Place::Element)?,
                identity: self.groups.members(root).iter().any(|s| {
                    self.a
                        .exposure
                        .get(s)
                        .is_none_or(|x| x.identity || x.unknown)
                }),
            },
            Some(Kind::Range) => {
                let mut ty = Ty::WORD;
                if !self.a.policy.wrap() {
                    for &s in self.groups.members(root) {
                        let body = &self.p.function(s.function).body;
                        let frame = self.a.frame(s.function);
                        if body.args(s.value)[1..]
                            .iter()
                            .any(|&v| !frame.fact(v).interval.word())
                        {
                            ty = Ty::INTEGER;
                        }
                    }
                }
                Layout::Range(ty)
            }
            Some(Kind::Iterator) => {
                use imre_analysis::Adapter;
                let kind = self.a.adapters.get(&root).copied();
                if self
                    .groups
                    .members(root)
                    .iter()
                    .any(|s| self.a.adapters.get(s).copied() != kind)
                {
                    return Err("distinct iterator adapters share one unresolved cursor".into());
                }
                let item = self.slot_type(root, Place::Element)?;
                let source = match kind {
                    Some(Adapter::Parts(method)) => Traversal::Parts(method),
                    Some(Adapter::File(stream)) => Traversal::File(stream),
                    Some(Adapter::Generator(f)) => {
                        let (ty, _) = self.generator(f)?;
                        self.aggregates.insert(root, ty);
                        self.active.remove(&root);
                        return Ok(ty);
                    }
                    None => Traversal::Sequence(self.slot_type(root, Place::IteratorSource)?),
                    Some(Adapter::Enumerate) => {
                        let input = self.slot_type(root, |s| Place::Lane(s, 0))?;
                        let Layout::Tuple(parts) = self.types.get(item) else {
                            return Err("enumerate product must be a tuple".into());
                        };
                        Traversal::Enumerate {
                            input,
                            counter: parts[0],
                        }
                    }
                    Some(Adapter::Map(apply)) => {
                        let truth = |s: Site| {
                            let body = &self.p.function(s.function).body;
                            self.a.frame(s.function).fact(body.args(s.value)[1]).truth()
                        };
                        let strict = truth(root).filter(|&x| {
                            self.groups
                                .members(root)
                                .iter()
                                .all(|&s| truth(s) == Some(x))
                        });
                        let count = self.p.function(apply).params.len() - 1;
                        Traversal::Map {
                            apply,
                            callback: self.slot_type(root, Place::Callback)?,
                            strict,
                            inputs: (0..count)
                                .map(|i| self.slot_type(root, |s| Place::Lane(s, i as u32)))
                                .collect::<Result<Box<_>, _>>()?,
                        }
                    }
                    Some(Adapter::Zip(n)) => Traversal::Zip(
                        (0..n)
                            .map(|i| self.slot_type(root, |s| Place::Lane(s, i)))
                            .collect::<Result<Box<_>, _>>()?,
                    ),
                };
                self.types.insert(Layout::Step {
                    item,
                    completion: Ty::NONE,
                });
                let mut class: Option<imre_analysis::ClassShape> = None;
                for &s in self.groups.members(root) {
                    if let Some(&shape) = self.a.cursor_classes.get(&s) {
                        class = Some(match class {
                            None => shape,
                            Some(other) => other
                                .combine(shape)
                                .ok_or("incompatible cursor identities")?,
                        });
                    }
                }
                Layout::Iterator {
                    source,
                    item,
                    class,
                }
            }
            _ => return Err("cannot determine aggregate layout".into()),
        };
        let ty = self.types.insert(layout);
        self.aggregates.insert(root, ty);
        self.active.remove(&root);
        Ok(ty)
    }
}
