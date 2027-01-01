use crate::{Action, Layout, NumberPath, Plan, Ty};
use imre_analysis::{Input, Place};
use imre_ir::{Body, Func, Op, Problem, Term, Unwind};

/// Fail before handing an incompatible edge, ABI, or partial machine
/// operation to the backend. Any narrower conversion remains checked.
pub fn check(p: &Plan<'_>) -> Result<(), Problem> {
    let a = p.analysis;
    for (index, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let f = Func::at(index);
        let fun = p.program.function(f);
        let body = &fun.body;
        let plan = p.body(f);
        for b in body.blocks().filter(|&b| frame.live(b)) {
            let at_end = |s: String| Problem::new(fun.file, body.end_span(b), s);
            let term = body.term(b);
            if let Term::Return(v) = term {
                conversion(p, plan.ty(v), plan.result).map_err(at_end)?;
            }
            if let Term::Branch { condition, .. } = term
                && plan.ty(condition) != Ty::BOOL
            {
                return Err(at_end("branch requires a boolean".into()));
            }
            for edge in body.outgoing(b).filter(|&e| frame.taken(e)) {
                if !frame.live(body.target(edge)) {
                    return Err(at_end("edge reaches an omitted block".into()));
                }
                for (&arg, &param) in body.inputs(edge).iter().zip(body.params(body.target(edge))) {
                    conversion(p, plan.ty(arg), plan.ty(param)).map_err(at_end)?;
                }
            }
            for &v in body.params(b).iter().chain(body.ops(b)) {
                let err = |msg: String| p.program.at(f, v, msg);
                let args = body.args(v);
                let inst = plan.inst(v);
                let site = imre_analysis::Site {
                    function: f,
                    value: v,
                };
                let allocates = matches!(inst.action, Action::Iterator | Action::New(..));
                if allocates == (inst.allocation == crate::Allocation::None) {
                    return Err(err("inconsistent allocation operation".into()));
                }
                if inst.allocation == crate::Allocation::Frame
                    && !a.exposure.get(&site).is_some_and(|x| x.frame_local())
                {
                    return Err(err("frame allocation lacks a lifetime proof".into()));
                }
                if a.policy.wrap() && inst.ty == Ty::INTEGER {
                    return Err(err("wrap64 cannot contain managed integers".into()));
                }
                if let Unwind::Handler(edge) = body.inst(v).unwind
                    && !frame.taken(edge)
                {
                    return Err(err("missing exceptional edge".into()));
                }
                match &inst.action {
                    Action::Import {
                        module,
                        conditional,
                    } => {
                        let m = &p.program.modules[module];
                        if p.bodies[m.init.index()].is_none() || inst.ty != Ty::ERASED {
                            return Err(err("module has no native initializer".into()));
                        }
                        if let Some((parent, leaf)) = m.parent {
                            let place = Place::Global(parent, leaf);
                            if p.slots.get(&place) != Some(&Ty::ERASED) || !p.needs_flag(place) {
                                return Err(err(
                                    "submodule publication requires a distinct binding".into(),
                                ));
                            }
                        } else if *conditional {
                            return Err(err("conditional import needs a package".into()));
                        }
                    }
                    Action::DefineClass(c) => {
                        if !frame.single_visit(b) {
                            return Err(err(
                                "repeated class construction requires per-definition storage"
                                    .into(),
                            ));
                        }
                        let info = p.program.class(*c);
                        if inst.ty != Ty::ERASED || a.hierarchy.order(*c).first() != Some(c) {
                            return Err(err("class has no resolved runtime identity".into()));
                        }
                        for (&n, &v) in info.members.iter().zip(&args[info.base_count..]) {
                            let Some(&storage) = p.slots.get(&Place::ClassMember(*c, n)) else {
                                return Err(err("missing class member storage".into()));
                            };
                            conversion(p, plan.ty(v), storage).map_err(err)?;
                        }
                    }
                    Action::Lookup { candidates, .. } => {
                        if candidates.is_empty() {
                            return Err(err("empty lookup".into()));
                        }
                        for step in candidates {
                            let Some(&ty) = p.slots.get(&step.slot) else {
                                return Err(err("unallocated lookup candidate".into()));
                            };
                            if step.bind && ty != Ty::ERASED {
                                return Err(err("binding requires a unique function".into()));
                            }
                            let source = if step.bind { plan.ty(args[0]) } else { ty };
                            conversion(p, source, inst.ty).map_err(err)?;
                        }
                    }
                    Action::Delete(slot) => {
                        if !p.slots.contains_key(slot) || !p.needs_flag(*slot) {
                            return Err(err("deletion requires tracked storage".into()));
                        }
                    }
                    Action::Load(slot) | Action::Store(slot) => {
                        let Some(&storage) = p.slots.get(slot) else {
                            return Err(err(format!("missing slot {slot:?}")));
                        };
                        if matches!(inst.action, Action::Load(_)) {
                            conversion(p, storage, inst.ty).map_err(err)?;
                        } else {
                            conversion(p, plan.ty(*args.last().unwrap()), storage).map_err(err)?;
                        }
                    }
                    Action::Direct(call) | Action::New(_, Some(call)) => {
                        let Some(target) = p.bodies[call.callee.index()].as_ref() else {
                            return Err(err("missing callee body".into()));
                        };
                        let params = p.program.function(call.callee).body.params(Body::ENTRY);
                        if params.len() != call.inputs.len() {
                            return Err(err("unbound call parameters".into()));
                        }
                        for (&input, &param) in call.inputs.iter().zip(params) {
                            let src = match input {
                                Input::Value(value) => plan.ty(value),
                                Input::Instance => inst.ty,
                                Input::Receiver => plan.ty(args[0]),
                                Input::Default(name) => p
                                    .slots
                                    .get(&Place::Default(
                                        p.program.versions.definition(call.callee),
                                        name,
                                    ))
                                    .copied()
                                    .ok_or_else(|| err("missing default value".into()))?,
                            };
                            conversion(p, src, target.ty(param)).map_err(err)?;
                        }
                        if matches!(inst.action, Action::Direct(_)) {
                            conversion(p, target.result, inst.ty).map_err(err)?;
                        }
                    }
                    Action::Local(_) if plan.ty(args[0]) != Ty::UNBOUND => {
                        conversion(p, plan.ty(args[0]), inst.ty).map_err(err)?;
                    }
                    Action::Binary(_, NumberPath::Word) => {
                        if !inst.ty.small()
                            || args.iter().any(|&v| !plan.ty(v).small())
                            || (!a.policy.wrap() && !frame.fact(v).interval.word())
                        {
                            return Err(err("unproved native integer operation".into()));
                        }
                    }
                    Action::Iterator
                        if !matches!(p.types.get(inst.ty), Layout::Iterator { .. }) =>
                    {
                        return Err(err("invalid iterator storage".into()));
                    }
                    Action::Advance
                        if !matches!(p.types.get(plan.ty(args[0])), Layout::Iterator { .. }) =>
                    {
                        return Err(err("advance without an iterator".into()));
                    }
                    Action::Parameter if body.op(v) != Op::Param => {
                        return Err(err("invalid block parameter".into()));
                    }
                    _ => (),
                }
            }
        }
    }
    Ok(())
}

fn conversion(p: &Plan<'_>, from: Ty, to: Ty) -> Result<(), String> {
    p.types.bridge(from, to).ok_or_else(|| {
        format!(
            "no ABI conversion from {:?} to {:?}",
            p.types.get(from),
            p.types.get(to)
        )
    })?;
    Ok(())
}
