use super::{Key, Obs, Solver, Task};
use crate::{BindingError, Call, Fact, Input, Interval, Kind, Member, Place, Site, alternatives};
use imre_ir::{Binary, Body, Builtin, Func, Op, Program, Symbol, Value};

fn bind(
    p: &Program,
    target: Kind,
    callee: Func,
    receiver: Option<Input>,
    operands: &[Value],
    keywords: &[Symbol],
) -> Result<Call, BindingError> {
    let f = p.function(callee);
    let n = operands.len() - keywords.len(); // checked by semantic IR verification
    use imre_ir::ParamMode;
    let mut positional = receiver
        .into_iter()
        .chain(operands[..n].iter().copied().map(Input::Value));
    let mut inputs = Vec::with_capacity(f.params.len());
    let mut rest = crate::Rest::default();
    let mut has_kwargs = false;
    for param in &f.params {
        inputs.push(match param.mode {
            ParamMode::Varargs => {
                rest.positional.extend(&mut positional);
                Some(Input::Varargs)
            }
            ParamMode::Kwargs => {
                has_kwargs = true;
                Some(Input::Kwargs)
            }
            ParamMode::KeywordOnly => None,
            _ => positional.next(),
        });
    }
    let excess = positional.next().is_some();
    for (&k, &v) in keywords.iter().zip(&operands[n..]) {
        // The names of positional-only and variadic parameters are valid
        // keys in **kwargs. They never bind those parameters by name.
        if let Some(i) = f
            .params
            .iter()
            .position(|param| param.mode.keyword() && param.name == k)
        {
            if inputs[i].replace(Input::Value(v)).is_some() {
                return Err(BindingError::duplicate(p.name(f.name), p.name(k)));
            }
        } else if has_kwargs {
            rest.keywords.push((k, v));
        } else {
            return Err(BindingError::unexpected(p, f, k, keywords));
        }
    }
    if excess {
        return Err(BindingError::excess(
            p,
            f,
            n + usize::from(receiver.is_some()),
            &inputs,
        ));
    }
    for (input, param) in inputs.iter_mut().zip(&f.params) {
        if input.is_none() && f.defaults.contains(&param.name) {
            *input = Some(Input::Default(param.name));
        }
    }
    if inputs.iter().any(Option::is_none) {
        return Err(BindingError::missing(p, f, &inputs));
    }
    let inputs = inputs.into_iter().flatten().collect();
    let rest = (!rest.positional.is_empty() || !rest.keywords.is_empty()).then(|| Box::new(rest));
    Ok(Call {
        target,
        callee,
        inputs,
        rest,
    })
}

impl Solver<'_> {
    pub(super) fn call(&mut self, site: Site, op: Op, args: &[Fact]) -> Fact {
        let target = &args[0];
        let Some(kinds) = target.kinds.as_slice() else {
            return Fact::unknown();
        };
        let p = self.p;
        let operands = &p.function(site.function).body.args(site.value)[1..];
        let keywords = match op {
            Op::CallNamed(k) | Op::Pull(Some(k)) => p.keywords[k.index()].as_slice(),
            _ => &[],
        };
        if matches!(op, Op::Pull(_))
            && !kinds.is_empty()
            && !matches!(kinds,[Kind::Member(Member::Span(m))] if m.op.result()==crate::SpanResult::Parts)
        {
            return self.unknown(site, "invalid iterator producer");
        }
        // A previous visit may have seen only failing alternatives.
        // Recompute this obligation when the target set grows.
        if kinds.len() > 1 {
            self.unresolved.remove(&site);
        }
        let mut failed = 0usize;
        let mut results = Fact::default();
        for &kind in kinds {
            let result = match kind {
                Kind::Native(Builtin::Property) | Kind::PropertyEditor(..) => {
                    if kinds.len() != 1 {
                        return self.unknown(
                            site,
                            "property construction requires one active constructor",
                        );
                    }
                    self.make_property(site, kind, &args[1..], keywords)
                }
                Kind::Class(_) if self.out.hierarchy.is_exception(kind) => {
                    if !keywords.is_empty() || operands.len() > 1 {
                        return self.unknown(site, "custom exception argument binding");
                    }
                    if self.out.hierarchy.exception_matches(
                        kind,
                        Kind::Native(Builtin::Error(imre_ir::ErrorClass::StopIteration)),
                    ) && let [value] = &args[1..]
                        && self.observes_stop()
                    {
                        self.stop_value(value);
                    }
                    self.effect(Obs::Allocate(site));
                    Fact::of(Kind::Exception)
                }
                Kind::Class(c) => {
                    if self
                        .out
                        .hierarchy
                        .order(c)
                        .iter()
                        .any(|&base| p.class(base).native.is_some())
                    {
                        return self
                            .unknown(site, "native class requires its instance constructor");
                    }
                    self.effect(Obs::Allocate(site));
                    let instance = Fact::object(Kind::Record(c), site);
                    let initializer = p
                        .names
                        .find("__init__")
                        .map_or_else(Fact::default, |n| self.raw_member(c, n));
                    if let Some(Kind::Function(f)) = initializer.kind() {
                        if p.function(f).body.is_generator() {
                            return self
                                .unknown(site, "__init__ must return None, not a generator");
                        }
                        match bind(p, kind, f, Some(Input::Instance), operands, keywords) {
                            Ok(call) => {
                                self.invoke(site, call, &instance);
                            }
                            Err(e) => return self.unknown(site, e.diagnostic),
                        }
                    } else if !initializer.bottom() {
                        return self.unknown(site, "unresolved initializer descriptor");
                    } else if !operands.is_empty() {
                        return self.unknown(site, "constructor arguments without initializer");
                    }
                    instance
                }
                Kind::Record(c) => {
                    // Special methods are resolved on the type, bypassing
                    // any instance attribute of the same spelling.
                    let Some(n) = p.names.find("__call__") else {
                        return self.unknown(site, "record has no __call__");
                    };
                    let hook = self.raw_member(c, n);
                    if hook.bottom() {
                        continue;
                    }
                    let Some(Kind::Function(f)) = hook.kind() else {
                        return self.unknown(site, "callable object requires descriptor dispatch");
                    };
                    let value = Fact {
                        sites: target.sites.clone(),
                        ..Fact::of(kind)
                    };
                    match bind(p, kind, f, Some(Input::Receiver), operands, keywords) {
                        Ok(call) => self.invoke(site, call, &value),
                        Err(e) => return self.unknown(site, e.diagnostic),
                    }
                }
                _ if kind.noncallable().is_some() => {
                    self.effect(Obs::Raise);
                    failed += 1;
                    continue;
                }
                Kind::Function(f)
                | Kind::Method(f, _)
                | Kind::BoundClass(f, _)
                | Kind::StaticMethod(f) => {
                    let (receiver, value) = match kind {
                        Kind::BoundClass(_, class) => {
                            (Some(Input::Receiver), Fact::of(Kind::Class(class)))
                        }
                        Kind::Method(_, class) => (
                            Some(Input::Receiver),
                            Fact {
                                sites: target.sites.clone(),
                                ..Fact::of(Kind::Record(class))
                            },
                        ),
                        _ => (None, Fact::default()),
                    };
                    match bind(p, kind, f, receiver, operands, keywords) {
                        Ok(call) => self.invoke(site, call, &value),
                        Err(e) => {
                            // Another alternative can still return normally.
                            // A rejected signature cannot contribute a value.
                            self.out.rejected.insert((site, kind), e);
                            self.effect(Obs::Raise);
                            failed += 1;
                            continue;
                        }
                    }
                }
                Kind::Native(
                    Builtin::Zip
                    | Builtin::Next
                    | Builtin::Iter
                    | Builtin::Slice
                    | Builtin::ClassMethod
                    | Builtin::StaticMethod,
                ) if !keywords.is_empty() => {
                    return self.unknown(site, "unexpected keyword on a positional builtin");
                }
                Kind::Native(Builtin::Enumerate)
                    if !keywords.is_empty()
                        && !(keywords.len() == 1
                            && operands.len() == 2
                            && p.name(keywords[0]) == "start") =>
                {
                    return self.unknown(site, "unsupported enumerate keyword");
                }
                Kind::Native(b) => {
                    let value = if b.bind_consumer(p, operands.len(), keywords).is_ok() {
                        if b == Builtin::Complex {
                            self.effect(Obs::Raise);
                            match imre_ir::native::COMPLEX.bind(self.p, &args[1..], keywords) {
                                Ok([real, imag])
                                    if real.is_none_or(|v| {
                                        v.kind().is_some_and(|k| {
                                            k.numeric() || (k == Kind::Complex && imag.is_none())
                                        })
                                    }) && imag
                                        .is_none_or(|v| v.kind().is_some_and(Kind::numeric)) =>
                                {
                                    Fact::of(Kind::Complex)
                                }
                                Ok(_) => self.unknown(
                                    site,
                                    "complex constructor needs real numbers or one complex value",
                                ),
                                Err(e) => self.unknown(site, e),
                            }
                        } else if b == Builtin::Sorted {
                            if args.len() != 2 + keywords.len() {
                                return self
                                    .unknown(site, "sorted requires one positional iterable");
                            }
                            self.sort_options(site, &args[2..], keywords);
                            let list = self.builtin(site, Builtin::List, &args[1..2]);
                            self.observe_order(self.out.slot(Place::Element(site)));
                            list
                        } else if b == Builtin::Open {
                            let spec = match crate::FileOpen::resolve(self.p, &args[1..], keywords)
                            {
                                Ok(open) => open,
                                Err(reason) => return self.unknown(site, reason),
                            };
                            self.out.files.insert(site, spec);
                            let stream = spec.stream();
                            self.out.adapters.insert(site, crate::Adapter::File(stream));
                            self.write(Place::Element(site), &Fact::of(stream.item()));
                            self.effect(Obs::Allocate(site));
                            self.effect(Obs::External);
                            self.effect(Obs::Raise);
                            Fact::object(Kind::Iterator, site)
                        } else if b == Builtin::Compile {
                            self.compile_ast(site, operands, keywords)
                        } else {
                            self.builtin(site, b, &args[1..])
                        }
                    } else {
                        self.effect(Obs::Raise);
                        Fact::of(Kind::None)
                    };
                    if kinds.len() > 1 {
                        self.out.frames[site.function.index()]
                            .native_results
                            .entry((site.value, b))
                            .or_default()
                            .join(&value, false, self.out.policy.wrap());
                    }
                    value
                }
                Kind::Member(Member::Span(method)) => {
                    use crate::{SpanOp, SpanResult};
                    if let Err(reason) = method.bind(p, &args[1..], keywords) {
                        return self.unknown(site, reason);
                    }
                    match method.op.result() {
                        SpanResult::Predicate => {
                            let matched =
                                if matches!(method.op, SpanOp::StartsWith | SpanOp::EndsWith) {
                                    let receiver = self.each(target, Place::Receiver);
                                    let result = self.literal_affix(method, &receiver, &args[1..]);
                                    if result.is_none() {
                                        self.effect(Obs::Raise);
                                    }
                                    result
                                } else {
                                    None
                                };
                            Fact::boolean(matched)
                        }
                        SpanResult::Same => {
                            self.effect(Obs::Raise);
                            if method.op == SpanOp::Join {
                                if args[1].has(Kind::Iterator) {
                                    self.advance(&args[1]);
                                }
                                self.items(&args[1]);
                                self.effect(Obs::Allocate(site));
                            }
                            Fact::of(method.receiver())
                        }
                        SpanResult::Parts => {
                            let result = if matches!(op, Op::Pull(_)) {
                                self.out
                                    .adapters
                                    .insert(site, crate::Adapter::Parts(method));
                                Kind::Iterator
                            } else {
                                self.init_length(site, Some(Interval::LENGTH));
                                Kind::List
                            };
                            self.write(Place::Element(site), &Fact::of(method.receiver()));
                            self.effect(Obs::Allocate(site));
                            self.effect(Obs::Raise);
                            Fact::object(result, site)
                        }
                    }
                }
                Kind::Member(Member::File(method)) => {
                    let Some(stream) = self.out.stream(target) else {
                        return self.unknown(site, "unresolved file receiver");
                    };
                    if !keywords.is_empty() || !method.accepts(operands.len()) {
                        return self.unknown(site, "unsupported arguments on file method");
                    }
                    self.effect(Obs::Raise);
                    self.effect(Obs::External);
                    match method.result(stream) {
                        Kind::Iterator => Fact {
                            sites: target.sites.clone(),
                            ..Fact::of(Kind::Iterator)
                        },
                        Kind::Int => Fact::int(Interval::LENGTH),
                        Kind::Bool => Fact::boolean(None),
                        k => Fact::of(k),
                    }
                }
                Kind::Member(Member::Cursor(action)) => {
                    if !keywords.is_empty() || operands.len() != action.arity() {
                        return self.unknown(site, "invalid generator method arguments");
                    }
                    self.resume_call(site, action, target, &args[1..])
                }
                Kind::Member(Member::Sort) => {
                    self.sort_options(site, &args[1..], keywords);
                    let Some(roots) = target.sites.as_slice() else {
                        return self.unknown(site, "unknown sort receiver");
                    };
                    for &root in roots {
                        self.effect(Obs::Read(Place::Length(root)));
                        let key = Place::Element(root);
                        let elements = self.read(key);
                        self.observe_order(elements.clone());
                        // Sorting changes order in place, with no resizing.
                        self.write(key, &elements);
                    }
                    Fact::of(Kind::None)
                }
                Kind::Member(method @ (Member::DictGet | Member::DictSetDefault)) => {
                    if !keywords.is_empty() || !(2..=3).contains(&args.len()) {
                        return self.unknown(
                            site,
                            "mapping lookup expects a key and optional positional default",
                        );
                    }
                    let default = args.get(2).cloned().unwrap_or_else(|| Fact::of(Kind::None));
                    let mut result = self.each(target, Place::Element);
                    result.join(&default, false, self.out.policy.wrap());
                    if method == Member::DictSetDefault {
                        let Some(roots) = target.sites.as_slice() else {
                            return self.unknown(site, "unknown dictionary receiver");
                        };
                        for &root in roots {
                            self.write(Place::Key(root), &args[1]);
                            self.write(Place::Element(root), &default);
                            self.resize(root);
                        }
                    }
                    self.effect(Obs::Raise);
                    result
                }
                Kind::Member(m) => self.container_call(site, m, target, &args[1..]),
                _ => return self.unknown(site, format!("unresolved call to {kind:?}")),
            };
            results.join(&result, false, self.out.policy.wrap());
        }
        if failed != 0 && failed == kinds.len() {
            self.unresolved.insert(site, super::Pending::Failure);
        }
        results
    }

    pub(super) fn invoke(&mut self, site: Site, mut call: Call, receiver: &Fact) -> Fact {
        let definition = call.callee;
        let callee = self
            .p
            .versions
            .resolve(site.function, site.value, definition);
        call.callee = callee;
        self.activate(Task {
            function: callee,
            block: Body::ENTRY,
        });
        let body = &self.p.function(callee).body;
        for (&param, &input) in body.params(Body::ENTRY).iter().zip(&call.inputs) {
            // Packed arguments are new objects for each activation. Use the
            // implementation's formal as their allocation site. They then
            // participate in the ordinary alias, storage and lifetime solve.
            let root = Site::new(callee, param);
            let fact = match input {
                Input::Varargs => {
                    let items = call.positional();
                    for (i, &item) in items.iter().enumerate() {
                        let fact = match item {
                            Input::Value(v) => self.operand(v),
                            Input::Receiver | Input::Instance => receiver.clone(),
                            _ => unreachable!("only positional arguments can be packed"),
                        };
                        self.write(Place::Component(root, i as u32), &fact);
                        self.write(Place::Element(root), &fact);
                    }
                    self.effect(Obs::Allocate(root));
                    Fact::object(Kind::Tuple(items.len() as u32), root)
                }
                Input::Kwargs => {
                    self.init_length(root, Some(Interval::point(call.keywords().len() as i64)));
                    for &(key, v) in call.keywords() {
                        let item = self.operand(v);
                        self.write(Place::Key(root), &Fact::string(key));
                        self.write(Place::Element(root), &item);
                    }
                    self.effect(Obs::Allocate(root));
                    Fact::object(Kind::Dict, root)
                }
                Input::Receiver | Input::Instance => receiver.clone(),
                Input::Value(v) => self.operand(v),
                Input::Default(n) => self.read(Place::Default(definition, n)),
            };
            self.publish(Key::Value(root), &fact);
        }
        let actual = self.out.frame(callee).returned_value(&call);
        if actual.is_none() {
            self.out.frames[callee.index()].require_result();
        }
        let calls = self.out.frames[site.function.index()]
            .calls
            .entry(site.value)
            .or_default();
        if !calls.contains(&call) {
            calls.push(call);
        }
        if body.is_generator() {
            return self.generator(site, callee);
        }
        self.watch(Key::Return(callee));
        let result = &self.out.frame(callee).result;
        if !result.bottom()
            && let Some(value) = actual
        {
            // Keep the original call and its effects. Project only its
            // successful result, after all supplied arguments have run.
            return self.operand(value);
        }
        let result = result.clone();
        if result.bottom() && self.out.value(site).bottom() {
            // A function with no syntactic return has no normal payload.
            // Cycles with unresolved returns must still be diagnosed.
            let body = &self.p.function(callee).body;
            if !body
                .blocks()
                .any(|b| matches!(body.term(b), imre_ir::Term::Return(_)))
            {
                self.unresolved.insert(site, super::Pending::Failure);
            }
        }
        result
    }

    /// Lexicographic ordering can see through any number of shallow
    /// copies. Subscribe to the mutable rows (including those nested in
    /// tuples), not just the list whose slots are being permuted.
    fn observe_order(&mut self, first: Fact) {
        let mut pending = vec![first];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(item) = pending.pop() {
            let (Some(kinds), Some(roots)) = (item.kinds.as_slice(), item.sites.as_slice()) else {
                self.effect(Obs::Opaque);
                continue;
            };
            for &kind in kinds {
                if !matches!(kind, Kind::List | Kind::Tuple(_)) {
                    continue;
                }
                for &root in roots {
                    if !seen.insert((root, kind)) {
                        continue;
                    }
                    match kind {
                        Kind::List => {
                            self.effect(Obs::Read(Place::Length(root)));
                            pending.push(self.read(Place::Element(root)));
                        }
                        Kind::Tuple(n) => {
                            for i in 0..n {
                                pending.push(self.read(Place::Component(root, i)));
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
    }

    fn sort_options(&mut self, site: Site, args: &[Fact], keywords: &[Symbol]) {
        // Merge scratch has no observable Python identity.
        self.effect(Obs::Raise);
        match imre_ir::native::ORDER.bind(self.p, args, keywords) {
            Err(e) => {
                self.unknown(site, e);
            }
            Ok([key, reverse]) => {
                if key.is_some_and(|f| f.kind() != Some(Kind::None)) {
                    self.unknown(site, "sort key requires a typed callback");
                }
                if let Some(value) = reverse {
                    self.observe_roots(value, |root| Obs::Read(Place::Length(root)));
                }
            }
        }
    }

    fn container_call(&mut self, site: Site, m: Member, target: &Fact, args: &[Fact]) -> Fact {
        let Some(sites) = target.sites.as_slice() else {
            return Fact::unknown();
        };
        if let Member::View(view) = m {
            if !args.is_empty() {
                return self.unknown(site, "dictionary view expects no arguments");
            }
            return self.dict_view(site, view, target);
        }
        let element = match m {
            Member::Extend if args.len() == 1 => {
                if args[0].has(Kind::Iterator) {
                    self.advance(&args[0]);
                }
                Some(self.items(&args[0]))
            }
            Member::Add | Member::Append if args.len() == 1 => Some(args[0].clone()),
            _ => None,
        };
        for &root in sites {
            if let Some(value) = &element {
                self.write(Place::Element(root), value);
            }
            if matches!(m, Member::Clear | Member::Remove | Member::Pop) {
                self.effect(Obs::Delete(Place::Element(root)));
            }
            if m != Member::Copy {
                self.resize(root);
            }
        }
        if m == Member::Pop {
            return self.each(target, Place::Element);
        }
        if m == Member::Copy {
            let n = self.each(target, Place::Length);
            if !n.bottom() {
                self.init_length(site, Some(n.interval))
            }
            let value = self.each(target, Place::Element);
            self.write(Place::Element(site), &value);
            self.effect(Obs::Allocate(site));
            let mut out = Fact::default();
            for &root in sites {
                self.watch(Key::Value(root));
                for &kind in alternatives(self.out.value(root)) {
                    out.join(&Fact::object(kind, site), false, self.out.policy.wrap());
                }
            }
            return out;
        }
        Fact::of(Kind::None)
    }

    fn type_of(&mut self, site: Site, x: &Fact) -> Fact {
        let Some(tags) = x.kinds.as_slice() else {
            return Fact::unknown();
        };
        let mut out = Fact::default();
        for &k in tags {
            if k == Kind::Iterator {
                out.join(&self.cursor_types(site, x), false, self.out.policy.wrap());
                continue;
            }
            let Some(class) = k.python_type() else {
                return self.unknown(site, format!("unresolved Python type for {k:?}"));
            };
            out.join(&Fact::of(class), false, self.out.policy.wrap());
        }
        out
    }

    fn builtin(&mut self, site: Site, b: Builtin, args: &[Fact]) -> Fact {
        use Builtin::*;
        let wrap = self.out.policy.wrap();
        let int = || Fact::int(Interval::full(wrap));
        match b {
            ClassMethod | StaticMethod if let [value] = args => {
                if !value
                    .kinds
                    .as_slice()
                    .is_some_and(|kinds| kinds.iter().all(|k| matches!(k, Kind::Function(_))))
                {
                    return self.unknown(site, "method wrapper requires a finite set of functions");
                }
                crate::FunctionView::constructor(b)
                    .unwrap()
                    .project(value.clone(), None)
            }
            Object if args.is_empty() => {
                self.effect(Obs::Allocate(site));
                Fact::object(Kind::Object, site)
            }
            Type if args.len() == 1 => self.type_of(site, &args[0]),
            IsInstance | IsSubclass if args.len() == 2 => {
                if b == IsInstance && args[0].has(Kind::Iterator) {
                    self.cursor_types(site, &args[0]);
                }
                self.check_class(&args[0], &args[1], b == IsSubclass)
            }
            SysException if args.is_empty() => {
                let mut value = Fact::of(Kind::Exception);
                if self
                    .p
                    .function(site.function)
                    .body
                    .context(site.value)
                    .is_none()
                {
                    self.effect(Obs::Read(Place::HandledError));
                    value.join(&Fact::of(Kind::None), false, wrap);
                }
                value
            }
            Error(k) => {
                if args.len() > 1 {
                    return self.unknown(site, "multiple exception arguments");
                }
                if k == imre_ir::ErrorClass::StopIteration
                    && let [value] = args
                    && self.observes_stop()
                {
                    self.stop_value(value);
                }
                self.effect(Obs::Allocate(site));
                Fact::of(Kind::Exception)
            }
            Slice => self.make_slice(site, args),
            Print | Seed => {
                self.effect(Obs::External);
                Fact::of(Kind::None)
            }
            Random | Time | Monotonic | PerfCounter => {
                self.effect(Obs::External);
                if b == Random {
                    Fact::real(crate::Real::UNIT)
                } else {
                    Fact::of(Kind::Float)
                }
            }
            Float if args.len() == 1 => Fact::real(
                args[0]
                    .kind()
                    .map(|kind| args[0].as_real(kind))
                    .unwrap_or_default(),
            ),
            Float if args.is_empty() => Fact::real(crate::Real::point(0.0)),
            Float => Fact::of(Kind::Float),
            Math(op) => {
                use imre_ir::native::Scalar;
                self.effect(Obs::Raise);
                match op.result() {
                    Scalar::Integer if args[0].kind().is_some_and(Kind::integer) => {
                        Fact::int(args[0].interval)
                    }
                    Scalar::Integer => int(),
                    Scalar::Real => Fact::of(Kind::Float),
                    Scalar::Predicate => Fact::boolean(None),
                }
            }
            Factorial if args.len() == 1 => {
                let mut input = args[0].interval;
                input.min = Some(input.min.unwrap_or(0).max(0));
                if let Some(i) = crate::Growth::Factorial.image(input) {
                    Fact::int(i)
                } else if wrap {
                    int()
                } else {
                    Fact::int(Interval {
                        min: Some(1),
                        max: None,
                    })
                }
            }
            Int if args.len() == 1 && args[0].kind().is_some_and(Kind::integer) => {
                Fact::int(args[0].interval)
            }
            Int if args.len() == 1 && args[0].kind() == Some(Kind::Float) => {
                args[0].reals.truncated().map(Fact::int).unwrap_or_else(int)
            }
            Int => int(),
            Sum if (1..=2).contains(&args.len()) => {
                if args[0].has(Kind::Iterator) {
                    self.advance(&args[0]);
                }
                let items = self.items(&args[0]);
                // The unchanged start can reach the consumer on exhaustion.
                // Keep its actual kind, including bool. Resolve the loop
                // operations once the complete input shape is available.
                let mut result = args
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| Fact::int(Interval::point(0)));
                if items.has(Kind::Float) || result.has(Kind::Float) {
                    result.join(&Fact::of(Kind::Float), false, wrap);
                }
                if (result.has(Kind::Int) || result.has(Kind::Bool))
                    && (items.has(Kind::Int) || items.has(Kind::Bool))
                {
                    result.join(&int(), false, wrap);
                }
                result
            }
            Id | Hash => {
                if b == Id
                    && let Some(arg) = args.first()
                {
                    self.observe_roots(arg, Obs::Identity);
                    self.observe_functions(arg);
                }
                Fact::int(Interval::WORD)
            }
            Abs if args.first().and_then(Fact::kind) == Some(Kind::Complex) => {
                self.effect(Obs::Raise);
                Fact::of(Kind::Float)
            }
            Abs if args.first().and_then(Fact::kind) == Some(Kind::Float) => {
                Fact::real(args[0].reals.abs())
            }
            Abs => int(),
            Pow if args.len() == 2 => self.binary(site, Binary::Pow, &args[0], &args[1]),
            Min | Max => self.needs_expansion(site, "extremum requires an ordered selection"),
            Divmod if args.len() == 2 => {
                for (i, op) in [(0, Binary::FloorDiv), (1, Binary::Rem)] {
                    let value = self.binary(site, op, &args[0], &args[1]);
                    self.write(Place::Component(site, i), &value);
                    self.write(Place::Element(site), &value);
                }
                Fact::object(Kind::Tuple(2), site)
            }
            Len if args.len() == 1 => self
                .cardinality(&args[0])
                .map(Fact::int)
                .unwrap_or_default(),
            All | Any if args.len() == 1 => {
                if args[0].has(Kind::Iterator) {
                    self.advance(&args[0]);
                }
                self.items(&args[0]);
                Fact::boolean(None)
            }
            Bool => Fact::boolean(None),
            Str | Repr | Ascii => {
                self.effect(Obs::Allocate(site));
                Fact::of(Kind::Str)
            }
            Bytes if args.len() <= 1 => {
                if let Some(src) = args.first() {
                    if src.kind() == Some(Kind::Bytes) {
                        return src.clone();
                    }
                    if src.has(Kind::Iterator) {
                        self.advance(src);
                    }
                    if !src.kind().is_some_and(Kind::integer) {
                        self.items(src);
                    }
                    self.effect(Obs::Allocate(site));
                    self.effect(Obs::Raise);
                }
                Fact::of(Kind::Bytes)
            }
            List | Set | Dict => {
                if b == List {
                    let n = if let Some(source) = args.first() {
                        self.cardinality(source)
                    } else {
                        Some(Interval::point(0))
                    };
                    self.init_length(site, n);
                } else {
                    // Duplicates may collapse. A successful construction
                    // from an empty source is empty, and a nonempty one
                    // cannot introduce more entries than its source.
                    let n = match args.first() {
                        None => Some(Interval::point(0)),
                        Some(source) if b == Set => self.cardinality(source).map(|n| {
                            Interval::new(
                                i64::from(n.min.is_some_and(|x| x > 0)),
                                n.max.unwrap_or(i64::MAX),
                            )
                        }),
                        _ => Some(Interval::LENGTH),
                    };
                    self.init_length(site, n);
                }
                if let Some(arg) = args.first() {
                    if arg.has(Kind::Iterator) {
                        self.advance(arg);
                    }
                    let item = self.items(arg);
                    self.write(Place::Element(site), &item);
                }
                self.effect(Obs::Allocate(site));
                Fact::object(
                    match b {
                        List => Kind::List,
                        Set => Kind::Set,
                        _ => Kind::Dict,
                    },
                    site,
                )
            }
            Range | RandRange if (1..=3).contains(&args.len()) => {
                let (start, stop) = if args.len() == 1 {
                    (Interval::point(0), args[0].interval)
                } else {
                    (args[0].interval, args[1].interval)
                };
                let step = args.get(2).map_or(Interval::point(1), |a| a.interval);
                let bounds = Interval::range(start, stop, step);
                let item = Fact::int(if wrap && !bounds.word() {
                    Interval::WORD
                } else {
                    bounds
                });
                if b == RandRange {
                    self.effect(Obs::External);
                    return item;
                }
                self.init_length(
                    site,
                    Some(super::cardinality::range_length(
                        start,
                        stop,
                        step,
                        item.interval,
                    )),
                );
                self.write(Place::Element(site), &item);
                Fact::object(Kind::Range, site)
            }
            Iter if args.len() == 1 => self.iterator(site, &args[0]),
            Next if (1..=2).contains(&args.len()) => {
                if args.len() == 1 {
                    self.effect(Obs::RaiseStop);
                }
                self.advance_observing(&args[0], args.len() == 1);
                let mut value = self.next_item(site, &args[0]);
                if let Some(fallback) = args.get(1) {
                    value.join(fallback, false, wrap);
                }
                value
            }
            Enumerate if (1..=2).contains(&args.len()) => {
                self.adapt(site, crate::Adapter::Enumerate, args)
            }
            Zip => self.adapt(site, crate::Adapter::Zip(args.len() as u32), args),
            GetAttr | HasAttr if args.len() >= 2 => {
                if args[1].is_syntax_name()
                    && let Some(domain) = args[0].syntax_fields(self.p)
                    && (args.len() == 2 || (b == GetAttr && args.len() == 3))
                {
                    if b == HasAttr {
                        return Fact::boolean(None);
                    }
                    let mut field = self.field_result(site, &args[0], domain);
                    if let Some(default) = args.get(2) {
                        field.join(default, false, wrap);
                    }
                    field
                } else if let Some(n) = args[1].text() {
                    let mut member = self.get(site, &args[0], n);
                    if b == HasAttr {
                        return Fact::boolean(None);
                    }
                    if let Some(fallback) = args.get(2) {
                        member.join(fallback, false, wrap);
                    }
                    member
                } else {
                    self.observe_roots(&args[0], Obs::DynamicRead);
                    if b == HasAttr {
                        Fact::boolean(None)
                    } else {
                        Fact::unknown()
                    }
                }
            }
            SetAttr | DelAttr if args.len() == if b == SetAttr { 3 } else { 2 } => {
                if let Some(n) = args[1].text() {
                    return self.write_attribute(site, &args[0], n, args.get(2));
                }
                self.observe_roots(&args[0], Obs::DynamicWrite);
                self.effect(Obs::Opaque);
                Fact::of(Kind::None)
            }
            _ => self.unknown(site, format!("unresolved native call {b:?}")),
        }
    }
}
