use super::{Obs, Solver};
use crate::{Call, Fact, Interval, Kind, Member, Place, Site, alternatives, literal_word};
use imre_ir::{Binary, Builtin, Class, Compare, Op, Symbol, Unary};

impl Solver<'_> {
    pub(super) fn transfer(&mut self, site: Site, op: Op, args: &[Fact]) -> Fact {
        let policy = self.out.policy;
        let wrap = policy.wrap();
        let none = || Fact::of(Kind::None);
        let owner = self.p.function(site.function).file;
        let global = |n| Place::Global(owner, n);
        match op {
            Op::None => none(),
            Op::Bool(b) => Fact::boolean(Some(b)),
            Op::Int(n) => Fact::int(
                literal_word(self.p.name(n), policy).map_or(Interval::full(wrap), Interval::point),
            ),
            Op::Imaginary(_) => Fact::of(Kind::Complex),
            Op::Float(n) => Fact::real(
                self.p
                    .name(n)
                    .parse()
                    .map(crate::Real::point)
                    .unwrap_or_default(),
            ),
            Op::Getter(n) => self.accessor(site, &args[0], n, imre_ir::Accessor::Get),
            Op::Setter(n) => self.accessor(site, &args[0], n, imre_ir::Accessor::Set),
            Op::Deleter(n) => self.accessor(site, &args[0], n, imre_ir::Accessor::Delete),
            Op::CheckDispatch(_) | Op::CheckPattern(_) => Fact::of(Kind::None),
            Op::OperandError(_) => Fact::of(Kind::Exception),
            Op::Special(protocol) => self.special_method(site, protocol, &args[0]),
            Op::Require(imre_ir::Contract::Delimiter { .. }) => Fact::of(Kind::Str),
            Op::Require(imre_ir::Contract::Text(mode)) => {
                if mode == imre_ir::Presentation::Ascii {
                    self.effect(Obs::Allocate(site));
                }
                Fact::of(Kind::Str)
            }
            Op::Require(imre_ir::Contract::Length) => Fact::int(Interval::LENGTH),
            Op::Require(imre_ir::Contract::Bool) => Fact::boolean(None),
            Op::Output => {
                self.effect(Obs::External);
                none()
            }
            Op::JoinText | Op::Format(_) | Op::Render(_) => {
                self.effect(Obs::Allocate(site));
                Fact::of(Kind::Str)
            }
            Op::Bytes(id) => Fact::bytes(id),
            Op::Str(s) => Fact::string(s),
            Op::Builtin(b) => Fact::of(Kind::builtin(b)),
            Op::Function(f) => {
                let def = self.p.function(f);
                let (defaults, cells) = args.split_at(def.defaults.len());
                for (&n, arg) in def.defaults.iter().zip(defaults) {
                    self.write(Place::Default(f, n), arg);
                }
                for (&n, arg) in def.captures.iter().zip(cells) {
                    self.write(Place::Capture(f, n), arg);
                }
                self.effect(Obs::Allocate(site));
                Fact::of(Kind::Function(f))
            }
            Op::Cell(_) => {
                self.effect(Obs::Allocate(site));
                Fact::object(Kind::Cell, site)
            }
            Op::Capture(n) => {
                self.read(Place::Capture(self.p.versions.definition(site.function), n))
            }
            Op::ReadCell => {
                let value = self.each(&args[0], Place::Cell);
                if value.bottom() && self.out.value(site).bottom() {
                    self.unresolved.insert(site, super::Pending::Failure);
                }
                value
            }
            Op::StoreCell | Op::DeleteCell => {
                let Some(roots) = args[0].sites.as_slice() else {
                    return self.unknown(site, "unbounded lexical cell roots");
                };
                for &root in roots {
                    if op == Op::StoreCell {
                        self.write(Place::Cell(root), &args[1]);
                    } else {
                        self.effect(Obs::Delete(Place::Cell(root)));
                    }
                }
                none()
            }
            Op::Class(c) => {
                let info = self.p.class(c);
                let (bases, values) = args.split_at(info.base_count);
                if let Err(msg) = self.out.hierarchy.define(c, bases) {
                    return self.unknown(site, format!("{msg} for {}", self.p.name(info.name)));
                }
                for (&n, value) in info.members.iter().zip(values) {
                    let key = Place::ClassMember(c, n);
                    // Absence is a property of the slot. It must not be
                    // delivered to readers as a Python value or block lookup
                    // of a value inherited from a base.
                    if value.has(Kind::Unbound) {
                        self.effect(Obs::Delete(key));
                    }
                    let published = crate::FunctionView::publish(self.p.name(n))
                        .project(value.without(Kind::Unbound), None);
                    if !published.bottom() {
                        for &kind in alternatives(&published) {
                            if let Kind::Property(id) = kind {
                                self.out.properties.publish(id, n);
                                self.effect(Obs::Write(Place::PropertyName(id)));
                            }
                        }
                        self.observe_roots(&published, Obs::Escape);
                        self.write(key, &published);
                    }
                }
                Fact::of(Kind::Class(c))
            }
            Op::Unbound(_) => Fact::of(Kind::Unbound),
            Op::Fallback => {
                let mut val = args[0].without(Kind::Unbound);
                if args[0].has(Kind::Unbound) {
                    val.join(&args[1], false, policy.wrap());
                }
                val
            }
            Op::ReadLocal(_) | Op::ReadName(_) => {
                let val = args[0].without(Kind::Unbound);
                if val.bottom() { none() } else { val }
            }
            Op::LoadGlobal(n) => {
                let mut value = self.read(global(n));
                if let Some(outer) = args.first() {
                    value.join(outer, false, policy.wrap());
                }
                value
            }
            Op::StoreGlobal(n) => {
                self.observe_roots(&args[0], Obs::Escape);
                self.write(global(n), &args[0]);
                none()
            }
            Op::DeleteGlobal(n) => {
                self.effect(Obs::Delete(global(n)));
                none()
            }
            Op::Import(n) | Op::ImportChild(n) if self.p.deferred.contains(&n) => {
                self.out.required_modules.insert(n);
                self.unknown(
                    site,
                    format!("module {} needs source expansion", self.p.name(n)),
                )
            }
            Op::Import(n) | Op::ImportChild(n) if self.p.modules.contains_key(&n) => {
                let module = self.p.modules[&n];
                let result = Fact::of(Kind::Module(n));
                if module.init != imre_ir::Program::ENTRY {
                    self.invoke(
                        site,
                        Call {
                            target: Kind::Module(n),
                            callee: module.init,
                            inputs: vec![],
                            rest: None,
                        },
                        &none(),
                    );
                    if let Some((file, leaf)) = module.parent {
                        let slot = Place::Global(file, leaf);
                        if matches!(op, Op::ImportChild(_)) {
                            self.effect(Obs::Read(slot));
                        }
                        self.write(slot, &result);
                    }
                }
                result
            }
            Op::Import(n) | Op::ImportChild(n) => {
                if self.intrinsic_module(n) {
                    return Fact::of(Kind::Module(n));
                }
                let result = self.read(Place::Registered(n));
                if result.bottom() && self.out.value(site).bottom() {
                    self.unresolved.insert(site, super::Pending::Import(n));
                }
                result
            }
            Op::ImportAll => {
                let Some(Kind::Module(name)) = args[0].kind() else {
                    return self.unknown(site, "wildcard import requires a known module");
                };
                let Some(source) = self.p.modules.get(&name).map(|m| m.file) else {
                    return self.unknown(site, "unresolved native wildcard exports");
                };
                let Some(explicit) = self.p.star_sources.get(&source) else {
                    return self.unknown(site, "missing source export summary");
                };
                self.wildcard_uses.entry(name).or_insert(site);
                if explicit.is_none() {
                    self.watch(super::Key::PublicNames(source));
                }
                let count = self.out.export_names(self.p, source).len();
                for i in 0..count {
                    let n = self.out.export_names(self.p, source)[i];
                    let field = self.read(Place::Global(source, n));
                    if !field.bottom() {
                        self.write(global(n), &field);
                    }
                }
                none()
            }
            Op::Get(n) | Op::From(n) => self.get(site, &args[0], n),
            Op::Set(n) | Op::Delete(n) => self.write_attribute(site, &args[0], n, args.get(1)),
            Op::Unary(Unary::Not) => Fact::boolean(args[0].truth().map(|v| !v)),
            Op::Unary(Unary::Pos | Unary::Neg) if args[0].kind() == Some(Kind::Complex) => {
                Fact::of(Kind::Complex)
            }
            Op::Unary(u) if args[0].kind() == Some(Kind::Float) => {
                Fact::real(args[0].reals.unary(u))
            }
            Op::Unary(u) if args[0].kind().is_some_and(Kind::integer) => {
                Fact::int(args[0].interval.unary(u, policy))
            }
            Op::Unary(_)
                if args[0]
                    .kinds
                    .as_slice()
                    .is_some_and(|tags| tags.iter().any(|k| matches!(k, Kind::Record(_)))) =>
            {
                self.needs_expansion(site, "unresolved unary operator")
            }
            Op::Unary(_) => self.unknown(site, "unresolved unary operator"),
            Op::Binary(bin) | Op::Augment(bin) => {
                if let (Some(x), Some(y)) = (args[0].kind(), args[1].kind())
                    && let Some(plan) = crate::ListOp::resolve(op, x, y)
                {
                    return self.sequence(site, plan, args);
                }
                self.binary(site, bin, &args[0], &args[1])
            }
            Op::Magnitude(_) => {
                self.effect(Obs::Raise);
                Fact::boolean(None)
            }
            Op::Compare(c) => {
                // A singleton sentinel tests the tag, not the identity of
                // another object. If the operand widens the solver revisits
                // this operation and records the identity observation.
                let null_test = matches!(c, Compare::Is | Compare::IsNot)
                    && args.iter().any(|a| a.kind() == Some(Kind::None));
                if matches!(c, Compare::Is | Compare::IsNot | Compare::Eq | Compare::Ne)
                    && !null_test
                {
                    for arg in args {
                        self.observe_functions(arg);
                        if matches!(c, Compare::Eq | Compare::Ne) && arg.has(Kind::Object) {
                            self.observe_roots(arg, Obs::Identity);
                        }
                    }
                }
                if matches!(c, Compare::Is | Compare::IsNot) && !null_test {
                    for arg in args {
                        self.observe_roots(arg, Obs::Identity);
                    }
                }
                if matches!(c, Compare::In | Compare::NotIn) {
                    if matches!(args[1].kind(), Some(Kind::Tuple(_))) {
                        return Fact::boolean(
                            self.tuple_contains(&args[0], &args[1])
                                .map(|hit| hit == (c == Compare::In)),
                        );
                    }
                    self.each(&args[1], Place::Element);
                }
                let truth = if let (Some(left), Some(right)) = (args[0].kind(), args[1].kind())
                    && left.singleton()
                    && right.singleton()
                {
                    match c {
                        Compare::Eq | Compare::Is => Some(left == right),
                        Compare::Ne | Compare::IsNot => Some(left != right),
                        _ => None,
                    }
                } else if args.iter().all(|a| a.kind().is_some_and(Kind::integer)) {
                    args[0].interval.compare(c, args[1].interval)
                } else if null_test {
                    let eq = if args.iter().all(|a| a.kind() == Some(Kind::None)) {
                        Some(true)
                    } else if args.iter().any(|a| !a.has(Kind::None)) {
                        Some(false)
                    } else {
                        None
                    };
                    eq.map(|b| b == (c == Compare::Is))
                } else if let Some(truth) = args[0]
                    .compare_literals(&args[1], self.p, |o| super::comparison::relation(o, c))
                {
                    Some(truth)
                } else {
                    self.tuple_compare(c, &args[0], &args[1])
                };
                Fact::boolean(truth)
            }
            test @ (Op::IsUnbound | Op::IsFunction(_) | Op::IsRecord(_) | Op::IsBuiltin(_)) => {
                let kind = Kind::from(test.tested().unwrap());
                Fact::boolean(if !args[0].has(kind) {
                    Some(false)
                } else {
                    args[0].kind().map(|k| k == kind)
                })
            }
            Op::FitsIndex(limit) => {
                let i = args[0].interval;
                let limit = i64::from(limit);
                Fact::boolean(
                    if i.max.is_some_and(|hi| hi < 0) || i.min.is_some_and(|lo| lo > limit) {
                        Some(false)
                    } else if i.min.is_some_and(|lo| lo >= 0) && i.max.is_some_and(|hi| hi <= limit)
                    {
                        Some(true)
                    } else {
                        None
                    },
                )
            }
            Op::Truth => Fact::boolean(args[0].truth()),
            Op::Call | Op::CallNamed(_) | Op::Pull(_) => self.call(site, op, args),
            Op::ListBuilder => {
                self.built_length(site, &args[0]);
                self.effect(Obs::Allocate(site));
                if args[0].kind() == Some(Kind::List) {
                    self.observe_roots(&args[0], |s| Obs::Read(Place::Length(s)));
                }
                Fact::object(Kind::List, site)
            }
            Op::Tuple | Op::List | Op::SetLiteral | Op::Dict => {
                if op == Op::List {
                    self.init_length(site, Some(crate::Interval::point(args.len() as i64)))
                } else if op == Op::Dict {
                    let pairs = args.len() as i64 / 2;
                    // Duplicate literal keys need not extend the dense prefix.
                    self.init_length(
                        site,
                        Some(crate::Interval::new(i64::from(pairs != 0), pairs)),
                    );
                }
                let kind = match op {
                    Op::Tuple => Kind::Tuple(args.len() as u32),
                    Op::List => Kind::List,
                    Op::SetLiteral => Kind::Set,
                    _ => Kind::Dict,
                };
                for (i, item) in args.iter().enumerate() {
                    if op == Op::Tuple {
                        self.write(Place::Component(site, i as u32), item);
                    }
                    let slot = if op == Op::Dict && i % 2 == 0 {
                        Place::Key(site)
                    } else {
                        Place::Element(site)
                    };
                    self.write(slot, item);
                }
                self.effect(Obs::Allocate(site));
                Fact::object(kind, site)
            }
            Op::Index | Op::SetIndex | Op::DeleteIndex
                if args[1]
                    .kinds
                    .as_slice()
                    .is_some_and(|k| k.contains(&Kind::Slice)) =>
            {
                self.section(site, op, args)
            }
            Op::Index => {
                let obj = &args[0];
                match obj.kind() {
                    Some(Kind::ModuleRegistry) => {
                        let Some(key) = args[1].text() else {
                            return self.unknown(site, "unbounded module key");
                        };
                        if self.p.modules.contains_key(&key) || self.p.name(key) == "sys" {
                            self.effect(Obs::Read(Place::Registered(key)));
                            return Fact::of(Kind::Module(key));
                        }
                        if self.intrinsic_module(key) {
                            return self.unknown(site, "unknown initial state of native module");
                        }
                        self.read(Place::Registered(key))
                    }
                    Some(Kind::Handle(
                        imre_ir::native::Handle::Children(_)
                        | imre_ir::native::Handle::Items(_)
                        | imre_ir::native::Handle::Names,
                    )) => self.items(obj),
                    Some(Kind::Argv | Kind::Str) => Fact::of(Kind::Str),
                    Some(Kind::Bytes) => Fact::octet(),
                    Some(Kind::Tuple(len)) if args[1].exact_int().is_some() => {
                        let i = args[1].exact_int().unwrap();
                        let index = if i < 0 { i + i64::from(len) } else { i };
                        if index < 0 || index >= i64::from(len) {
                            return none();
                        }
                        self.each(obj, |s| Place::Component(s, index as u32))
                    }
                    _ => self.each(obj, Place::Element),
                }
            }
            Op::SetIndex | Op::DeleteIndex => {
                if alternatives(&args[0])
                    .iter()
                    .any(|k| matches!(k, Kind::Handle(_)))
                {
                    return self.unknown(site, "mutation of a borrowed native collection");
                }
                if args[0].kind() == Some(Kind::ModuleRegistry) {
                    let Some(key) = args[1].text() else {
                        return self.unknown(site, "unbounded module key");
                    };
                    if self.p.modules.contains_key(&key) || self.intrinsic_module(key) {
                        return self.unknown(site, "replacement of a source or native module");
                    }
                    let slot = Place::Registered(key);
                    if let Some(value) = args.get(2) {
                        if !matches!(value.kind(), Some(Kind::Module(_))) {
                            return self.unknown(site, "registration requires a resolved module");
                        }
                        self.write(slot, value);
                    } else {
                        self.effect(Obs::Delete(slot));
                    }
                    return none();
                }
                let Some(sites) = args[0].sites.as_slice() else {
                    return self.unknown(site, "unbounded mutable item roots");
                };
                for &s in sites {
                    if let Some(v) = args.get(2) {
                        self.write(Place::Element(s), v);
                        if args[0].has(Kind::Dict) {
                            self.write(Place::Key(s), &args[1]);
                            self.resize(s);
                        }
                    } else {
                        self.effect(Obs::Delete(Place::Element(s)));
                        self.resize(s);
                    }
                }
                none()
            }
            Op::Unpack(_) => args[0].clone(),
            Op::Project(i) => {
                if let Some(Kind::Tuple(n)) = args[0].kind() {
                    // The length guard necessarily raised before any out-of-range
                    // assignment. Keep a unit placeholder on the dead normal edge.
                    if i >= n {
                        return none();
                    }
                    self.each(&args[0], |s| Place::Component(s, i))
                } else {
                    self.items(&args[0])
                }
            }
            Op::Iter => self.iterator(site, &args[0]),
            Op::Map(f) => self.adapt(site, crate::Adapter::Map(f), args),
            Op::CloseDelegate => {
                self.advance(&args[0]);
                none()
            }
            Op::Advance | Op::Delegate(_) => {
                if op == Op::Delegate(imre_ir::Resume::Send) {
                    self.advance_delegate(&args[0]);
                    self.forward_send(site, &args[0], &args[1]);
                } else {
                    self.advance(&args[0]);
                }
                Fact {
                    sites: args[0].sites.clone(),
                    ..Fact::of(Kind::Step)
                }
            }
            Op::Ready => {
                // A yield or callback result is required for readiness. Start
                // with the exhaustion path and subscribe to every item
                // cell. Once a producer publishes even None, both edges
                // become live. This grounds recursive delegation while
                // keeping code after a dead yield out of the item ABI.
                if let Some(roots) = args[0].sites.as_slice()
                    && !roots.is_empty()
                    && roots.iter().all(|r| {
                        matches!(
                            self.out.adapters.get(r),
                            Some(crate::Adapter::Generator(_) | crate::Adapter::Map(_))
                        )
                    })
                    && self.each(&args[0], Place::Element).bottom()
                {
                    return Fact::boolean(Some(false));
                }
                // A mapping with no possible entries has no key or payload
                // type, even when its items view has a product root. Filter
                // only those cursors. An apparently empty induction range
                // can still ground the element types of parallel lists until
                // exceptional exits are modeled in the normal value lattice.
                if let Some(root) = args[0].sites.only()
                    && !self.out.adapters.contains_key(&root)
                {
                    let source = self.read(Place::IteratorSource(root));
                    let body = &self.p.function(site.function).body;
                    let delegate = matches!(body.op(body.args(site.value)[0]), Op::Delegate(_));
                    if matches!(source.kind(), Some(Kind::Dict | Kind::DictView(_)))
                        || delegate
                            && matches!(
                                source.kind(),
                                Some(Kind::List | Kind::Set | Kind::Tuple(_))
                            )
                    {
                        let Some(n) = self.cardinality(&source) else {
                            return Fact::default();
                        };
                        if n.max == Some(0) {
                            return Fact::boolean(Some(false));
                        }
                    }
                }
                Fact::boolean(None)
            }
            Op::Item => self.each(&args[0], Place::Element),
            Op::Completion => self.completion(&args[0]),
            Op::ActiveError => {
                self.effect(Obs::Read(Place::HandledError));
                Fact::of(Kind::Exception)
            }
            Op::Traceback => Fact::of(Kind::Traceback),
            Op::EndHandler => Fact::of(Kind::None),
            Op::Exception => Fact::of(Kind::Exception),
            Op::Handles => Fact::boolean(None),
            Op::Sent => self.read(Place::Sent(site.function)),
            Op::Unsupported(s) => self.unknown(site, format!("unsupported {}", self.p.name(s))),
            Op::Param => unreachable!(),
        }
    }

    fn intrinsic_module(&self, name: Symbol) -> bool {
        matches!(
            self.p.name(name),
            "time" | "sys" | "math" | "random" | "builtins" | "_io"
        )
    }

    pub(super) fn items(&mut self, source: &Fact) -> Fact {
        if source.has(Kind::Dict)
            && let Some(sites) = source.sites.as_slice()
        {
            self.out.ordered.extend(sites);
        }
        source.items_with(self.out.policy.wrap(), |place| self.read(place))
    }

    pub(super) fn each(&mut self, fact: &Fact, slot: impl Fn(Site) -> Place) -> Fact {
        crate::read_sites(&fact.sites, self.out.policy.wrap(), |s| self.read(slot(s)))
    }

    /// Read in MRO order. The same path feeds physical lookup. Subscribe
    /// even to absent members so later writes can introduce a shadow.
    pub(super) fn raw_member(&mut self, c: Class, n: Symbol) -> Fact {
        let mut value = Fact::default();
        for key in self.out.class_path(self.p, c, n) {
            value.join(&self.read(key), false, self.out.policy.wrap());
        }
        value
    }

    pub(super) fn class_member(&mut self, c: Class, n: Symbol, instance: Option<&Fact>) -> Fact {
        crate::FunctionView::Access {
            owner: c,
            instance: instance.is_some(),
        }
        .project(self.raw_member(c, n), instance)
    }

    pub(super) fn write_attribute(
        &mut self,
        site: Site,
        object: &Fact,
        n: Symbol,
        value: Option<&Fact>,
    ) -> Fact {
        for &k in alternatives(object) {
            if self.p.name(n) == "__class__"
                || (k.has_name()
                    && matches!(self.p.name(n), "__name__" | "__qualname__" | "__module__"))
            {
                return self.unknown(site, "mutation of intrinsic class metadata");
            }
            let slot = match k {
                k if let Some(f) = crate::FunctionView::field(k, self.p.name(n)) => {
                    if !matches!(k, Kind::Function(_)) {
                        // A method only forwards reads, never writes.
                        self.effect(Obs::Raise);
                        continue;
                    }
                    let slot = Place::FunctionField(f, n);
                    if value.is_none() && self.p.name(n) == "__doc__" {
                        self.out.observed_functions.insert(f);
                        self.write(slot, &Fact::of(Kind::None));
                        continue;
                    }
                    if let Some(value) = value {
                        self.out.observed_functions.insert(f);
                        self.observe_roots(value, Obs::Escape);
                    }
                    slot
                }
                Kind::Handle(_) => {
                    if !k.syntax_edit(self.p, self.p.name(n), value, self.out.policy.wrap()) {
                        return self.unknown(site, "write outside the native field domain");
                    }
                    self.observe_roots(object, Obs::DynamicWrite);
                    self.effect(Obs::Raise);
                    continue;
                }
                Kind::Record(class) => Place::Field(class, n),
                Kind::Class(class) => Place::ClassMember(class, n),
                Kind::Module(m) if self.p.modules.contains_key(&m) => {
                    Place::Global(self.p.modules[&m].file, n)
                }
                _ => continue,
            };
            if let Some(v) = value {
                self.write(slot, v);
            } else {
                self.effect(Obs::Delete(slot));
            }
        }
        Fact::of(Kind::None)
    }

    pub(super) fn get(&mut self, site: Site, object: &Fact, name: Symbol) -> Fact {
        let mut out = Fact::default();
        let label = self.p.name(name);
        let Some(tags) = object.kinds.as_slice() else {
            return Fact::unknown();
        };
        for &k in tags {
            let item = match k {
                Kind::Exception if label == "value" => {
                    // Repeated exhaustion and ordinary iterators have no payload.
                    self.publish(super::Key::Memory(Place::StopValue), &Fact::of(Kind::None));
                    self.effect(Obs::Raise);
                    self.read(Place::StopValue)
                }
                Kind::Iterator if label == "__class__" => self.cursor_types(site, object),
                k if let Some(m) = crate::PropertyMember::resolve(k, label) => {
                    self.property_member(k, m)
                }
                k if let Some(view) = crate::FunctionView::attribute(k, label) => {
                    let mut result = Fact::of(view.apply(k));
                    if matches!(result.kind(), Some(Kind::Record(_))) {
                        result.sites = object.sites.clone();
                    }
                    result
                }
                k if let Some(f) = crate::FunctionView::field(k, label) => {
                    let mut value = self.read(Place::FunctionField(f, name));
                    if label == "__doc__" {
                        let default = match self.p.docstring(f) {
                            Some(doc) => Fact::string(doc),
                            None => Fact::of(Kind::None),
                        };
                        value.join(&default, false, self.out.policy.wrap());
                    } else {
                        self.effect(Obs::Raise);
                    }
                    value
                }
                k if let Some(result) = k.metadata(label).and_then(|m| m.result(k)) => {
                    Fact::of(result)
                }
                Kind::Complex if matches!(label, "real" | "imag") => Fact::of(Kind::Float),
                k if let Some(projection) = k.native_projection(self.p, label) => {
                    use imre_ir::native::Projection;
                    match projection {
                        Projection::Children(_, h) | Projection::Node(_, h) => Fact {
                            sites: object.sites.clone(),
                            ..Fact::of(Kind::Handle(h))
                        },
                        Projection::Names(_) => {
                            Fact::of(Kind::Handle(imre_ir::native::Handle::Names))
                        }
                        Projection::Field(_, domain) => self.field_result(site, object, domain),
                        Projection::Position(_) => {
                            Fact::int(crate::Interval::new(0, u32::MAX.into()))
                        }
                    }
                }
                Kind::Module(m) if self.p.modules.contains_key(&m) => {
                    self.read(Place::Global(self.p.modules[&m].file, name))
                }
                Kind::Module(m)
                    if let Some(id) = self.p.catalog.module(m)
                        && let Some(field) = self.static_field(site, id, name) =>
                {
                    field
                }
                Kind::Namespace(id) => self.static_field(site, id, name).unwrap_or_else(|| {
                    self.unknown(site, format!("unresolved namespace member {label}"))
                }),
                Kind::Slice => self.slice_field(site, object, label),
                Kind::Tuple(_) if let Some(field) = self.named_index(site, object, name) => field,
                Kind::Module(m) => match (self.p.name(m), label) {
                    ("sys", "argv") => Fact::of(Kind::Argv),
                    ("sys", "modules") => Fact::of(Kind::ModuleRegistry),
                    (module, label) => match Builtin::exported(module, label) {
                        Some(b) => Fact::of(Kind::builtin(b)),
                        None => {
                            self.unknown(site, format!("unresolved module member {module}.{label}"))
                        }
                    },
                },
                Kind::Class(c) => self.class_member(c, name, None),
                Kind::Record(c) => {
                    let mut value = self.read(Place::Field(c, name));
                    let inherited = self.class_member(c, name, Some(object));
                    value.join(&inherited, false, self.out.policy.wrap());
                    value
                }
                kind if let Some(method) = crate::SpanMethod::named(kind, label) => {
                    self.write(Place::Receiver(site), object);
                    Fact::object(Kind::Member(Member::Span(method)), site)
                }
                Kind::Iterator if label == "closed" && self.out.stream(object).is_some() => {
                    self.effect(Obs::External);
                    Fact::boolean(None)
                }
                Kind::Iterator
                    if let Some(method) = crate::FileMethod::named(label)
                        && self.out.stream(object).is_some() =>
                {
                    Fact {
                        sites: object.sites.clone(),
                        ..Fact::of(Kind::Member(Member::File(method)))
                    }
                }
                Kind::Iterator if let Some(op) = crate::CursorOp::named(label) => {
                    if !matches!(op, crate::CursorOp::Iter | crate::CursorOp::Next)
                        && !object.sites.as_slice().is_some_and(|roots| {
                            !roots.is_empty()
                                && roots.iter().all(|s| {
                                    matches!(
                                        self.out.adapters.get(s),
                                        Some(crate::Adapter::Generator(_))
                                    )
                                })
                        })
                    {
                        return self.unknown(site, format!("unresolved iterator method {label}"));
                    }
                    Fact {
                        sites: object.sites.clone(),
                        ..Fact::of(Kind::Member(Member::Cursor(op)))
                    }
                }
                Kind::Set | Kind::List | Kind::Dict => {
                    let method = match label {
                        "get" if k == Kind::Dict => Member::DictGet,
                        "setdefault" if k == Kind::Dict => Member::DictSetDefault,
                        "keys" if k == Kind::Dict => Member::View(crate::ProjectionKind::Keys),
                        "values" if k == Kind::Dict => Member::View(crate::ProjectionKind::Values),
                        "items" if k == Kind::Dict => Member::View(crate::ProjectionKind::Items),
                        "append" => Member::Append,
                        "sort" if k == Kind::List => Member::Sort,
                        "pop" => Member::Pop,
                        "add" => Member::Add,
                        "copy" => Member::Copy,
                        "clear" => Member::Clear,
                        "extend" => Member::Extend,
                        "remove" => Member::Remove,
                        _ => {
                            return self
                                .unknown(site, format!("unresolved container member {label}"));
                        }
                    };
                    Fact {
                        sites: object.sites.clone(),
                        ..Fact::of(Kind::Member(method))
                    }
                }
                Kind::None => continue,
                k if crate::FunctionView::missing(k, label) => {
                    self.effect(Obs::Raise);
                    continue;
                }
                _ => self.unknown(site, format!("unresolved {k:?}.{label}")),
            };
            out.join(&item, false, self.out.policy.wrap());
        }
        // A conditional class declaration can be absent on every live
        // exit. Wait for inherited and later writes before concluding
        // that this operation has only an exceptional result.
        if out.bottom()
            && self.out.value(site).bottom()
            && tags.iter().all(|k| match k {
                Kind::Class(c) | Kind::Record(c) => {
                    let order = self.out.hierarchy.order(*c);
                    let declared = order
                        .iter()
                        .any(|&base| self.p.class(base).members.contains(&name));
                    // Undeclared ordinary attributes can be absent on every
                    // instance. Do not invent a dictionary entry for an
                    // unsupported runtime descriptor or a dynamic hook.
                    if !declared {
                        return !order.is_empty()
                            && !(label.starts_with("__") && label.ends_with("__"))
                            && ["__getattr__", "__getattribute__"].into_iter().all(|hook| {
                                self.out.special(self.p, *c, hook) == crate::Resolution::Absent
                            });
                    }
                    order.iter().any(|&base| {
                        self.p.class(base).members.contains(&name)
                            && self.out.deleted.contains(&Place::ClassMember(base, name))
                    })
                }
                Kind::None => true,
                _ => {
                    crate::FunctionView::field(*k, label).is_some()
                        || crate::FunctionView::missing(*k, label)
                }
            })
        {
            self.unresolved.insert(site, super::Pending::Failure);
        }
        out
    }

    fn sequence(&mut self, site: Site, plan: crate::ListOp, args: &[Fact]) -> Fact {
        let source = &args[plan.source()];
        self.observe_roots(source, |s| Obs::Read(Place::Length(s)));
        let mut items = self.items(source);
        if plan.both() {
            self.observe_roots(&args[1], |s| Obs::Read(Place::Length(s)));
            let extra = self.items(&args[1]);
            items.join(&extra, false, self.out.policy.wrap());
        }
        if plan.in_place() {
            let Some(sites) = source.sites.as_slice() else {
                return self.unknown(site, "unbounded mutable list");
            };
            for &root in sites {
                self.resize(root);
                if plan.both() {
                    self.write(Place::Element(root), &items);
                } else {
                    self.effect(Obs::Delete(Place::Element(root)));
                }
            }
            source.clone()
        } else {
            let length = self.sequence_length(plan, args);
            self.init_length(site, length);
            self.effect(Obs::Allocate(site));
            self.write(Place::Element(site), &items);
            Fact::object(Kind::List, site)
        }
    }

    pub(super) fn binary(&mut self, site: Site, op: Binary, a: &Fact, b: &Fact) -> Fact {
        use Binary::*;
        let policy = self.out.policy;
        let (Some(left), Some(right)) = (a.kinds.as_slice(), b.kinds.as_slice()) else {
            return Fact::unknown();
        };
        let mut result = Fact::default();
        for &x in left {
            for &y in right {
                let item = if x.integer() && y.integer() && op != TrueDiv {
                    if op == Pow && !b.interval.min.is_some_and(|v| v >= 0) {
                        if b.interval.max.is_some_and(|v| v < 0) {
                            Fact::of(Kind::Float)
                        } else {
                            result.join(&Fact::of(Kind::Float), false, policy.wrap());
                            Fact::int(Interval::full(policy.wrap()))
                        }
                    } else if x == Kind::Bool && y == Kind::Bool && matches!(op, And | Or | Xor) {
                        Fact::boolean(None)
                    } else {
                        Fact::int(a.interval.binary(op, b.interval, policy))
                    }
                } else if (x == Kind::Complex && (y == Kind::Complex || y.numeric())
                    || y == Kind::Complex && x.numeric())
                    && matches!(op, Add | Sub | Mul | TrueDiv | Pow)
                {
                    if matches!(op, TrueDiv | Pow) || x.integer() || y.integer() {
                        self.effect(Obs::Raise);
                    }
                    Fact::of(Kind::Complex)
                } else if x.numeric() && y.numeric() {
                    // Integer true division rounds the mathematical ratio
                    // exactly once. Converting both operands first agrees
                    // only with a proof of exact binary64 representation.
                    if x == Kind::Float
                        || y == Kind::Float
                        || op == TrueDiv && a.lossless_real() && b.lossless_real()
                    {
                        Fact::real(a.as_real(x).binary(op, b.as_real(y)))
                    } else {
                        Fact::of(Kind::Float)
                    }
                } else if (x.span() && y == x && op == Add)
                    || (op == Mul && ((x.span() && y.integer()) || (y.span() && x.integer())))
                {
                    self.effect(Obs::Allocate(site));
                    Fact::of(if x.span() { x } else { y })
                } else if matches!(x, Kind::None) || matches!(y, Kind::None) {
                    continue;
                } else {
                    let message = format!("unresolved binary operation {x:?} {op:?} {y:?}");
                    if matches!(x, Kind::Record(_)) || matches!(y, Kind::Record(_)) {
                        return self.needs_expansion(site, message);
                    }
                    return self.unknown(site, message);
                };
                result.join(&item, false, policy.wrap());
            }
        }
        result
    }
}
