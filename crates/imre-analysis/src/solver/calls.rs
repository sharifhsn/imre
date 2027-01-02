use super::{Key, Obs, Solver, Task};
use crate::{Call, Fact, Input, Interval, Kind, Member, Place, Site, alternatives};
use imre_ir::{Body, Builtin, Func, Op, Program, Symbol, Value};

pub fn bind(
    p: &Program,
    target: Kind,
    callee: Func,
    receiver: Option<Input>,
    operands: &[Value],
    keywords: &[Symbol],
) -> Result<Call, String> {
    let f = p.function(callee);
    let name = p.name(f.name);
    let Some(n) = operands.len().checked_sub(keywords.len()) else {
        return Err(format!("invalid keyword count for {name}"));
    };
    let positional = n + usize::from(receiver.is_some());
    if positional > f.params.len() - f.keyword_only {
        return Err(format!("too many positional arguments to {name}"));
    }
    let mut inputs = vec![None; f.params.len()];
    for (i, v) in receiver
        .into_iter()
        .chain(operands[..n].iter().copied().map(Input::Value))
        .enumerate()
    {
        inputs[i] = Some(v);
    }
    for (&k, &v) in keywords.iter().zip(&operands[n..]) {
        let Some(i) = f
            .params
            .iter()
            .position(|&param| param == k)
            .filter(|&i| i >= f.positional_only)
        else {
            return Err(format!("unexpected keyword {} for {name}", p.name(k)));
        };
        if inputs[i].replace(Input::Value(v)).is_some() {
            return Err(format!("multiple values for {} in {name}", p.name(k)));
        }
    }
    let inputs = inputs
        .into_iter()
        .zip(&f.params)
        .map(|(arg, &param)| {
            arg.or_else(|| f.defaults.contains(&param).then_some(Input::Default(param)))
                .ok_or_else(|| format!("missing argument {} for {name}", p.name(param)))
        })
        .collect::<Result<_, _>>()?;
    Ok(Call {
        target,
        callee,
        inputs,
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
            Op::CallNamed(k) => p.keywords[k.index()].as_slice(),
            _ => &[],
        };
        let mut results = Fact::default();
        for &kind in kinds {
            let result = match kind {
                Kind::Class(c) => {
                    self.effect(Obs::Allocate(site));
                    let instance = Fact::object(Kind::Record(c), site);
                    let initializer = p
                        .names
                        .find("__init__")
                        .map_or_else(Fact::default, |n| self.class_member(c, n, None));
                    if let Some(Kind::Function(f)) = initializer.kind() {
                        match bind(p, kind, f, Some(Input::Instance), operands, keywords) {
                            Ok(call) => {
                                self.invoke(site, call, &instance);
                            }
                            Err(e) => return self.unknown(site, e),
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
                    let hook = self.class_member(c, n, None);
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
                        Err(e) => return self.unknown(site, e),
                    }
                }
                Kind::None => {
                    self.effect(Obs::Raise);
                    continue;
                }
                Kind::Function(f) | Kind::Method(f, _) => {
                    let (receiver, value) = match kind {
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
                        Err(e) => return self.unknown(site, e),
                    }
                }
                Kind::Native(b) => self.builtin(site, b, &args[1..]),
                Kind::Member(m) => self.container_call(site, m, target, &args[1..]),
                _ => return self.unknown(site, format!("unresolved call to {kind:?}")),
            };
            results.join(&result, false, self.out.policy.wrap());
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
            let fact = match input {
                Input::Receiver | Input::Instance => receiver.clone(),
                Input::Value(v) => self.operand(v),
                Input::Default(n) => self.read(Place::Default(definition, n)),
            };
            self.publish(
                Key::Value(Site {
                    function: callee,
                    value: param,
                }),
                &fact,
            );
        }
        let calls = self.out.frames[site.function.index()]
            .calls
            .entry(site.value)
            .or_default();
        if !calls.contains(&call) {
            calls.push(call);
        }
        self.watch(Key::Return(callee));
        self.out.frame(callee).result.clone()
    }

    fn container_call(&mut self, site: Site, m: Member, target: &Fact, args: &[Fact]) -> Fact {
        let Some(sites) = target.sites.as_slice() else {
            return Fact::unknown();
        };
        let element = match m {
            Member::Extend if args.len() == 1 => Some(self.items(&args[0])),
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
                self.effect(Obs::Write(Place::Length(root)));
            }
        }
        if m == Member::Pop {
            return self.each(target, Place::Element);
        }
        if m == Member::Copy {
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

    fn builtin(&mut self, site: Site, b: Builtin, args: &[Fact]) -> Fact {
        use Builtin::*;
        let wrap = self.out.policy.wrap();
        let int = || Fact::int(Interval::full(wrap));
        match b {
            Print | Seed => {
                self.effect(Obs::External);
                Fact::of(Kind::None)
            }
            Random | Time => {
                self.effect(Obs::External);
                Fact::of(Kind::Float)
            }
            Float | Log | Sqrt => Fact::of(Kind::Float),
            Int if args.len() == 1 && args[0].kind().is_some_and(Kind::integer) => {
                Fact::int(args[0].interval)
            }
            Int | Sum => int(),
            Id | Hash => {
                if b == Id
                    && let Some(arg) = args.first()
                {
                    self.observe_roots(arg, Obs::Identity);
                }
                Fact::int(Interval::WORD)
            }
            Abs if args.first().and_then(Fact::kind) == Some(Kind::Float) => Fact::of(Kind::Float),
            Abs => int(),
            Pow if args.len() == 2 && args[1].interval.max.is_some_and(|x| x < 0) => {
                Fact::of(Kind::Float)
            }
            Pow => int(),
            Min | Max => {
                if args.len() == 1 {
                    self.items(&args[0])
                } else {
                    let mut out = Fact::default();
                    for arg in args {
                        out.join(arg, false, wrap);
                    }
                    out
                }
            }
            Divmod => {
                for i in 0..2 {
                    self.write(Place::Component(site, i), &int());
                }
                self.write(Place::Element(site), &int());
                Fact::object(Kind::Tuple(2), site)
            }
            Len => {
                if let Some(obj) = args.first() {
                    for &s in obj.sites.as_slice().unwrap_or_default() {
                        self.effect(Obs::Read(Place::Length(s)));
                    }
                    if let Some(Kind::Tuple(n)) = obj.kind() {
                        return Fact::int(Interval::point(n.into()));
                    }
                }
                Fact::int(Interval::LENGTH)
            }
            Bool | All | Any | IsInstance => Fact::boolean(None),
            Str => Fact::of(Kind::Str),
            List | Set | Dict => {
                if let Some(arg) = args.first() {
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
                self.write(Place::Element(site), &item);
                Fact::object(Kind::Range, site)
            }
            Iter if args.len() == 1 => self.iterator(site, &args[0]),
            Next if !args.is_empty() => self.items(&args[0]),
            GetAttr | HasAttr if args.len() >= 2 => {
                if let Some(n) = args[1].text {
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
            SetAttr | DelAttr if args.len() >= 2 => {
                if let Some(n) = args[1].text {
                    for &kind in alternatives(&args[0]) {
                        if let Kind::Record(c) = kind {
                            if let Some(value) = args.get(2) {
                                self.write(Place::Field(c, n), value);
                            } else {
                                self.effect(Obs::Delete(Place::Field(c, n)));
                            }
                        }
                    }
                } else {
                    self.observe_roots(&args[0], Obs::DynamicWrite);
                    self.effect(Obs::Opaque);
                }
                Fact::of(Kind::None)
            }
            _ => self.unknown(site, format!("unresolved native call {b:?}")),
        }
    }
}
