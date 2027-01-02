use crate::{Action, Bounds, Evidence, Layout, NumberPath, Plan, Ty};
use imre_analysis::{Input, Kind, Place};
use imre_ir::{Body, Compare, Func, Op, Problem, Term, Unwind};

/// Fail before handing an incompatible edge, ABI, or partial machine
/// operation to the backend. Any narrower conversion remains checked.
pub fn check(p: &Plan<'_>) -> Result<(), Problem> {
    let a = p.analysis;
    if !p.reuse.is_empty() || !p.regions.is_empty() {
        let entry = p.program.function(imre_ir::Program::ENTRY);
        let invalid = |s: &str| Problem::new(entry.file, entry.body.end_span(Body::ENTRY), s);
        let regions = a.record_regions(p.program);
        if !p.reuse.is_empty() {
            let keys = imre_analysis::Replay::keys(p.program, a, &regions);
            if !crate::reuse::valid(p, &keys) {
                return Err(invalid("invalid scalar reuse proof"));
            }
        }
        if !p.regions_valid(regions) {
            return Err(invalid("invalid allocation region proof"));
        }
    }
    for (index, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let f = Func::at(index);
        let fun = p.program.function(f);
        let body = &fun.body;
        let plan = p.body(f);
        let generator = p.generators.get(&f);
        let invalid = |s: &str| Problem::new(fun.file, body.end_span(Body::ENTRY), s);
        let dense = imre_analysis::loops::dense_builders(body, a, f).map_err(|s| invalid(&s))?;
        if body.is_generator() != generator.is_some() {
            return Err(invalid("generator execution kind differs from its plan"));
        }
        if let Some(g) = generator {
            let graph = imre_ir::verify_body(body).map_err(|s| invalid(&s))?;
            let points = graph.suspensions(body, |e| frame.taken(e));
            if (g.item == Ty::ERASED) != points.is_empty()
                || points != frame.suspensions.as_ref()
                || g.fields != crate::GeneratorPlan::fields(body, &points)
                || g.owned_cursor != a.owned_input_cursor(p.program, f)
                || !matches!(p.types.get(plan.result), Layout::Iterator {
                    source:crate::Traversal::Generator(target), item, ..
                } if *target==f && *item==g.item)
            {
                return Err(invalid("generator cursor or saved value mismatch"));
            }
            for &v in &g.fields {
                if matches!(
                    plan.inst(v).allocation,
                    crate::Allocation::Frame
                        | crate::Allocation::Buffer
                        | crate::Allocation::Region
                ) {
                    return Err(invalid("suspended frame would retain automatic storage"));
                }
            }
        }
        for b in body.blocks().filter(|&b| frame.live(b)) {
            let at_end = |s: String| Problem::new(fun.file, body.end_span(b), s);
            let term = body.term(b);
            if let Term::Return(v) = term {
                let target = generator.map_or(plan.result, |g| g.completion);
                conversion(p, plan.ty(v), target).map_err(at_end)?;
            }
            if let Term::Yield { value, .. } = term {
                let g = generator.ok_or_else(|| invalid("yield requires a generator"))?;
                conversion(p, plan.ty(value), g.item).map_err(at_end)?;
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
                let root = plan.inst(v);
                if matches!(root.action, Action::Sent) != (body.op(v) == Op::Sent)
                    || body.op(v) == Op::Sent && generator.is_none_or(|g| g.sent != root.ty)
                {
                    return Err(err("invalid resume payload".into()));
                }
                let transport = match (body.op(v), &root.action) {
                    (Op::Delegate(channel), Action::Delegate(c)) => channel == *c,
                    (Op::CloseDelegate, Action::CloseDelegate)
                    | (Op::Completion, Action::Completion) => true,
                    (Op::Delegate(_) | Op::CloseDelegate | Op::Completion, _)
                    | (_, Action::Delegate(_) | Action::CloseDelegate | Action::Completion) => {
                        false
                    }
                    _ => true,
                };
                if !transport {
                    return Err(err("delegation channel mismatch".into()));
                }
                match (body.op(v), &root.action) {
                    (Op::CheckPattern(id), Action::CheckPattern) if root.ty == Ty::NONE => {
                        let source = p.program.patterns[id.index()];
                        let right = frame.fact(args[1]);
                        let mapping = !matches!(source.input, imre_ir::FormatInput::Single);
                        let shape = right.format_input(mapping) == Some(source.input);
                        if !shape || frame.fact(args[0]).text() != Some(source.literal) {
                            return Err(err("format operands changed after specialization".into()));
                        }
                    }
                    (Op::Render(id), Action::Render(field))
                        if id == *field && root.ty == Ty::TEXT => {}
                    (Op::CheckPattern(_) | Op::Render(_), _)
                    | (_, Action::CheckPattern | Action::Render(_)) => {
                        return Err(err("invalid format operation".into()));
                    }
                    (Op::CheckDispatch(order), Action::CheckDispatch)
                        if root.ty == Ty::NONE
                            && a.valid_operator_order(
                                p.program,
                                order,
                                frame.fact(args[0]),
                                frame.fact(args[1]),
                            ) => {}
                    (Op::OperandError(op), Action::OperandError(declined))
                        if op == *declined && root.ty == Ty::EXCEPTION => {}
                    (Op::CheckDispatch(_) | Op::OperandError(_), _)
                    | (_, Action::CheckDispatch | Action::OperandError(_)) => {
                        return Err(err(
                            "operator dispatch no longer agrees with class slots".into()
                        ));
                    }
                    _ => {}
                }
                if let Some(error) = body.context(v) {
                    if plan.ty(error) != Ty::EXCEPTION {
                        return Err(err("wrong active exception type".into()));
                    }
                } else if !frame.observes_handler()
                    && (frame
                        .executions(p.program, v)
                        .any(|target| a.frame(target).observes_handler())
                        || root.leaves().iter().any(|i| {
                            matches!(i.action, Action::Native(imre_ir::Builtin::SysException))
                        }))
                {
                    return Err(err("missing ambient exception parameter".into()));
                }
                let tags = if let Action::Dispatch(arms) = &root.action {
                    let Some(&source) = args.first() else {
                        return Err(err("dispatch has no operand".into()));
                    };
                    let Layout::Variant(tags) = p.types.get(plan.ty(source)) else {
                        return Err(err("dispatch requires tagged input".into()));
                    };
                    if tags.len() != arms.len()
                        || tags.is_empty()
                        || root.allocation != crate::Allocation::None
                    {
                        return Err(err("incomplete dispatch plan".into()));
                    }
                    Some(tags)
                } else {
                    None
                };
                for (index, inst) in root.leaves().iter().enumerate() {
                    let input_type = || tags.map_or_else(|| plan.ty(args[0]), |tags| tags[index].1);
                    conversion(p, inst.ty, root.ty).map_err(err)?;
                    if let Some(tags) = tags {
                        let kind = tags[index].0;
                        let valid = match &inst.action {
                            Action::New(c, _) => {
                                kind == Kind::Class(*c)
                                    && *p.types.get(inst.ty) == Layout::Record(*c)
                            }
                            Action::Direct(call) => call.target == kind,
                            Action::Native(b) => kind == Kind::Native(*b),
                            Action::PropertyMember(member) => matches!(body.op(v),Op::Get(n)
                                if imre_analysis::PropertyMember::resolve(kind,p.program.name(n))==Some(*member)),
                            Action::FunctionAttribute(view) => matches!(body.op(v), Op::Get(n)
                                if imre_analysis::FunctionView::attribute(kind, p.program.name(n)) == Some(*view)),
                            Action::FunctionField(f) => kind.definition() == Some(*f),
                            Action::EditField(_) => matches!(kind, Kind::Handle(_)),
                            Action::HandleField(field) => matches!(body.op(v), Op::Get(n)
                                if kind.native_projection(p.program,p.program.name(n))==Some(*field)),
                            Action::Member(m) => kind == Kind::Member(*m),
                            Action::StopValue => kind == Kind::Exception,
                            Action::Load(Place::Field(c, _))
                            | Action::Store(Place::Field(c, _))
                            | Action::Delete(Place::Field(c, _)) => kind == Kind::Record(*c),
                            Action::Store(Place::ClassMember(c, _))
                            | Action::Delete(Place::ClassMember(c, _)) => kind == Kind::Class(*c),
                            Action::Lookup { .. } => {
                                matches!(kind, Kind::Record(_) | Kind::Class(_))
                            }
                            Action::MissingAttribute(n) => {
                                matches!(kind, Kind::None | Kind::Record(_) | Kind::Class(_))
                                    || imre_analysis::FunctionView::missing(
                                        kind,
                                        p.program.name(*n),
                                    )
                            }
                            Action::Rejected(target) => *target == kind,
                            Action::NotCallable(name) => kind.noncallable() == Some(name),
                            _ => false,
                        };
                        if !valid {
                            return Err(err("mismatched dispatch alternative".into()));
                        }
                    }
                    let site = imre_analysis::Site::new(f, v);
                    if let Layout::List(item, crate::Extent::Narrow(storage)) = p.types.get(inst.ty)
                    {
                        let fact = frame.fact(v);
                        if *item != Ty::WORD
                            || (fact.has(Kind::List)
                                && !fact.sites.as_slice().is_some_and(|sites| {
                                    let mut lists = sites
                                        .iter()
                                        .copied()
                                        .filter(|&s| a.value(s).kind() == Some(Kind::List))
                                        .peekable();
                                    lists.peek().is_some() && lists.all(|s| storage.permits(a, s))
                                }))
                        {
                            return Err(err("unproved compact list storage".into()));
                        }
                    }
                    if let Layout::List(item, shape @ crate::Extent::Inline(n)) =
                        p.types.get(inst.ty)
                    {
                        // A selected alias may refer to multiple definitions.
                        // Check the common length at every use and recheck
                        // each allocating instruction against its own proof.
                        let fact = frame.fact(v);
                        if (fact.kind() == Some(Kind::List)
                            && a.stable_length(fact).and_then(|x| x.single())
                                != Some(i64::from(*n)))
                            || (matches!(inst.action, Action::List)
                                && *shape
                                    != crate::Extent::select(
                                        p.program,
                                        a,
                                        &[site],
                                        p.types.list_width(*item),
                                    ))
                        {
                            return Err(err("inline list lacks an invariant literal shape".into()));
                        }
                    }
                    if inst.allocation == crate::Allocation::Region
                        && !matches!(inst.action, Action::New(c, _) if tags.is_none() &&
                            p.regions.get(&c).is_some_and(|r| r.proof.roots.contains(&site)))
                    {
                        return Err(err("record lacks a region proof".into()));
                    }
                    if (inst.allocation == crate::Allocation::Buffer)
                        != p.buffers.contains_key(&site)
                        || p.buffers
                            .get(&site)
                            .is_some_and(|buf| p.buffer_candidate(site).map(|v| v.0) != Some(*buf))
                    {
                        return Err(err("invalid list buffer proof".into()));
                    }
                    if inst.allocation == crate::Allocation::Packed
                        && (tags.is_some() || !p.packed_candidate(site))
                    {
                        return Err(err("packed list lacks a stable extent".into()));
                    }
                    let allocates = matches!(
                        inst.allocation,
                        crate::Allocation::Buffer | crate::Allocation::Packed
                    ) || matches!(inst.action, Action::Iterator | Action::New(..))
                        || matches!(body.op(v), Op::Pull(_))
                        || (matches!(inst.action, Action::Member(imre_analysis::Member::View(_)))
                            && matches!(
                                p.types.get(inst.ty),
                                Layout::DictView { identity: true, .. }
                            ))
                        || matches!(inst.action,Action::MakeProperty(id) if p.types.property_shape(id).is_ok_and(|shape|shape.name_cell.is_some()))
                        || matches!(inst.action,Action::Cell if matches!(p.types.get(inst.ty),Layout::Cell(_)))
                        || matches!(inst.action,Action::Function(target) if a.needs_environment(p.program,target)&&!p.direct_environment(target));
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
                        && imre_analysis::may_unwind(
                            body.op(v),
                            args.first().map(|&x| frame.fact(x)),
                        )
                    {
                        return Err(err("missing exceptional edge".into()));
                    }
                    match &inst.action {
                        Action::Index(mode) | Action::SetIndex(mode) => {
                            let valid = match inst.action {
                                Action::Index(_) => body.op(v) == Op::Index && args.len() == 2,
                                _ => body.op(v) == Op::SetIndex && args.len() == 3,
                            };
                            if !valid
                                || (*mode != Bounds::Checked
                                    && (inst.evidence != Evidence::Proven
                                        || !matches!(
                                            p.types.get(plan.ty(args[0])),
                                            Layout::List(..)
                                        )
                                        || !plan.ty(args[1]).small()
                                        || *mode != Bounds::select(a, body, frame, args)))
                            {
                                return Err(err("list access lacks a stable bound".into()));
                            }
                        }
                        Action::Unpack { arity, exact } => {
                            if body.op(v) != Op::Unpack(*arity)
                                || args.len() != 1
                                || (*exact
                                    && (inst.evidence != Evidence::Proven
                                        || !matches!(
                                            p.types.get(plan.ty(args[0])),
                                            Layout::List(..) | Layout::Tuple(_)
                                        )
                                        || a.stable_length(frame.fact(args[0]))
                                            .and_then(|n| n.single())
                                            != Some(i64::from(*arity))))
                            {
                                return Err(err("unpacking lacks an exact size".into()));
                            }
                        }
                        Action::EditField(key) => {
                            let value = match (body.op(v), args) {
                                (Op::Set(n), [_, x]) if *key == n => Some(frame.fact(*x)),
                                (Op::Delete(n), [_]) if *key == n => None,
                                _ => return Err(err("malformed native field write".into())),
                            };
                            if !p.types.get(input_type()).exact_kind().is_some_and(|k| {
                                k.syntax_edit(
                                    p.program,
                                    p.program.name(*key),
                                    value,
                                    a.policy.wrap(),
                                )
                            }) {
                                return Err(err("unproven native field replacement".into()));
                            }
                        }
                        Action::HandleField(projection) => {
                            let Op::Get(n) = body.op(v) else {
                                return Err(err("native field without an attribute".into()));
                            };
                            if p.types
                                .get(input_type())
                                .exact_kind()
                                .and_then(|k| k.native_projection(p.program, p.program.name(n)))
                                != Some(*projection)
                            {
                                return Err(err("native field incompatible with class".into()));
                            }
                        }
                        Action::Metadata(m) => {
                            let Op::Get(n) = body.op(v) else {
                                return Err(err("metadata without an attribute".into()));
                            };
                            let source = frame.fact(args[0]);
                            if imre_analysis::Metadata::resolve(p.program.name(n), source)
                                != Some(*m)
                                || !m.covers(a, source, frame.fact(v))
                            {
                                return Err(err("inconsistent intrinsic class metadata".into()));
                            }
                        }
                        Action::Native(
                            b @ (imre_ir::Builtin::GetAttr | imre_ir::Builtin::HasAttr),
                        ) => {
                            if !(args.len() == 3
                                || args.len() == 4 && *b == imre_ir::Builtin::GetAttr)
                                || !frame.fact(args[2]).is_syntax_name()
                                || frame.fact(args[1]).syntax_fields(p.program).is_none()
                            {
                                return Err(err(
                                    "attribute lookup needs a bounded receiver and schema key"
                                        .into(),
                                ));
                            }
                        }
                        Action::Native(imre_ir::Builtin::Sorted) if !p.types.sortable(inst.ty) => {
                            return Err(err(
                                "sorted() needs a list with a native total order".into()
                            ));
                        }
                        Action::Member(imre_analysis::Member::Sort)
                            if !p.types.sortable(input_type()) =>
                        {
                            return Err(
                                err("sort() needs a list with a native total order".into()),
                            );
                        }
                        Action::Native(imre_ir::Builtin::Type)
                            if args.len() == 2
                                && !imre_analysis::Metadata::Class.covers(
                                    a,
                                    frame.fact(args[1]),
                                    frame.fact(v),
                                ) =>
                        {
                            return Err(err("inconsistent type() alternatives".into()));
                        }
                        Action::StopValue => {
                            if !matches!(body.op(v),Op::Get(n) if p.program.name(n) == "value")
                                || input_type() != Ty::EXCEPTION
                            {
                                return Err(err("invalid StopIteration.value access".into()));
                            }
                            let ty = p
                                .stop_value
                                .ok_or_else(|| err("missing StopIteration.value layout".into()))?;
                            conversion(p, ty, inst.ty).map_err(err)?;
                        }
                        Action::ActiveError
                            if body.op(v) != Op::ActiveError
                                || inst.ty != Ty::EXCEPTION
                                || !frame.observes_handler() =>
                        {
                            return Err(err("missing active exception input".into()));
                        }
                        Action::EndHandler
                            if body.op(v) != Op::EndHandler
                                || inst.ty != Ty::NONE
                                || !matches!(args,[x] if body.op(*x)==Op::Exception && plan.ty(*x)==Ty::EXCEPTION) =>
                        {
                            return Err(err("handler exit requires a caught exception".into()));
                        }
                        Action::Traceback
                            if body.op(v) != Op::Traceback
                                || !matches!(args,[x] if body.op(*x)==Op::Exception && plan.ty(*x)==Ty::EXCEPTION)
                                || p.types.get(inst.ty)
                                    != &Layout::Target(Kind::Traceback, Ty::ERASED) =>
                        {
                            return Err(err("traceback requires a caught exception".into()));
                        }
                        Action::Exception
                            if body.op(v) != Op::Exception || inst.ty != Ty::EXCEPTION =>
                        {
                            return Err(err("invalid exception payload".into()));
                        }
                        Action::Handles
                            if body.op(v) != Op::Handles
                                || args.len() != 2
                                || plan.ty(args[0]) != Ty::EXCEPTION
                                || inst.ty != Ty::BOOL =>
                        {
                            return Err(err("invalid exception filter".into()));
                        }
                        Action::Truncate => {
                            if body.op(v) != Op::Call
                                || args.len() != 2
                                || frame.fact(args[0]).kind()
                                    != Some(Kind::Native(imre_ir::Builtin::Int))
                                || frame.fact(args[1]).kind() != Some(Kind::Float)
                                || plan.ty(args[1]) != Ty::FLOAT
                                || inst.ty != Ty::WORD
                                || frame.fact(args[1]).reals.truncated().is_none()
                            {
                                return Err(err(
                                    "floating truncation lacks a signed word proof".into()
                                ));
                            }
                        }
                        Action::Forward => {
                            if !matches!(body.op(v),Op::LoadGlobal(n) if !a.memory.contains_key(&Place::Global(fun.file,n)))
                                || args.len() != 1
                            {
                                return Err(err("forward requires an unshadowed builtin".into()));
                            }
                            conversion(p, input_type(), inst.ty).map_err(err)?;
                        }
                        Action::MakeError(k) => {
                            if body.op(v) != Op::Call
                                || !(1..=2).contains(&args.len())
                                || !a.hierarchy.is_exception(*k)
                                || p.types.get(input_type()).exact_kind() != Some(*k)
                                || inst.ty != Ty::EXCEPTION
                            {
                                return Err(err("invalid exception constructor".into()));
                            }
                        }
                        Action::Native(imre_ir::Builtin::Open) => {
                            let keys = match body.op(v) {
                                Op::Call => &[][..],
                                Op::CallNamed(k) => p.program.keywords[k.index()].as_slice(),
                                _ => return Err(err("open without a call".into())),
                            };
                            let values = args[1..]
                                .iter()
                                .map(|&v| frame.fact(v).clone())
                                .collect::<Vec<_>>();
                            let spec = imre_analysis::FileOpen::resolve(p.program, &values, keys)
                                .map_err(err)?;
                            if a.file_open(site) != Some(spec)
                                || !matches!(p.types.get(inst.ty),Layout::Iterator{source:crate::Traversal::File(s),item,..} if *s==spec.stream() && p.types.get(*item).exact_kind()==Some(s.item()))
                            {
                                return Err(err("inconsistent stream policy".into()));
                            }
                        }
                        Action::FileClosed
                            if inst.ty != Ty::BOOL
                                || args.len() != 1
                                || !matches!(body.op(v),Op::Get(n) if p.program.name(n)=="closed")
                                || !matches!(
                                    p.types.get(input_type()),
                                    Layout::Iterator {
                                        source: crate::Traversal::File(_),
                                        ..
                                    }
                                ) =>
                        {
                            return Err(err("invalid file state read".into()));
                        }
                        Action::Receiver
                            if matches!(
                                frame.fact(v).kind(),
                                Some(Kind::Member(imre_analysis::Member::File(_)))
                            ) =>
                        {
                            let name = match body.op(v) {
                                Op::Get(n) => p.program.name(n),
                                Op::Special(op) => op.members()[0],
                                _ => return Err(err("invalid file descriptor".into())),
                            };
                            if args.len() != 1
                                || Some(inst.ty) != args.first().map(|&x| plan.ty(x))
                                || !matches!(
                                    p.types.get(inst.ty),
                                    Layout::Iterator {
                                        source: crate::Traversal::File(_),
                                        ..
                                    }
                                )
                                || imre_analysis::FileMethod::named(name)
                                    .map(|m| Kind::Member(imre_analysis::Member::File(m)))
                                    != frame.fact(v).kind()
                            {
                                return Err(err("invalid bound stream method".into()));
                            }
                        }
                        Action::Member(imre_analysis::Member::File(method)) => {
                            let Layout::Iterator {
                                source: crate::Traversal::File(stream),
                                ..
                            } = p.types.get(input_type())
                            else {
                                return Err(err("file method requires a stream".into()));
                            };
                            if body.op(v) != Op::Call
                                || !method.accepts(args.len() - 1)
                                || p.types.get(inst.ty).exact_kind() != Some(method.result(*stream))
                            {
                                return Err(err("invalid file method result".into()));
                            }
                        }
                        Action::Receiver
                            if !matches!(body.op(v), Op::Get(_) | Op::From(_))
                                || args.len() != 1 =>
                        {
                            return Err(err("a method needs one receiver".into()));
                        }
                        Action::Receiver
                            if matches!(
                                p.types.get(inst.ty),
                                Layout::Target(Kind::Member(imre_analysis::Member::Span(_)), _)
                            ) =>
                        {
                            if !matches!(body.op(v), Op::Get(_))
                                || args.len() != 1
                                || !matches!(p.types.get(inst.ty), Layout::Target(Kind::Member(imre_analysis::Member::Span(method)),payload) if *payload == Ty::span_receiver(*method) && *payload == input_type())
                            {
                                return Err(err("bad bound sequence receiver".into()));
                            }
                        }
                        Action::Member(imre_analysis::Member::Cursor(action)) => {
                            let Layout::Iterator { source, item, .. } = p.types.get(input_type())
                            else {
                                return Err(err("cursor method requires iterator storage".into()));
                            };
                            if args.len() != action.arity() + 1 {
                                return Err(err("invalid cursor method arity".into()));
                            }
                            use imre_analysis::CursorOp::*;
                            if matches!(action, Next | Send | Throw) && *item != Ty::ERASED {
                                conversion(p, *item, inst.ty).map_err(err)?;
                            }
                            match action {
                                Iter => conversion(p, input_type(), inst.ty).map_err(err)?,
                                Next => (),
                                Send | Throw | Close => {
                                    let crate::Traversal::Generator(target) = source else {
                                        return Err(err(
                                            "generator method requires a native frame".into(),
                                        ));
                                    };
                                    let g = p
                                        .generators
                                        .get(target)
                                        .ok_or_else(|| err("missing generator target".into()))?;
                                    if *action == Close {
                                        conversion(p, g.completion, inst.ty).map_err(err)?;
                                        conversion(p, Ty::NONE, inst.ty).map_err(err)?;
                                    } else if *action == Send {
                                        conversion(p, plan.ty(args[1]), g.sent).map_err(err)?;
                                    }
                                }
                            }
                        }
                        Action::Member(
                            method @ (imre_analysis::Member::DictGet
                            | imre_analysis::Member::DictSetDefault),
                        ) => {
                            let Layout::Dict(k, val, _) = p.types.get(input_type()) else {
                                return Err(err("lookup without a mapping".into()));
                            };
                            if !(2..=3).contains(&args.len()) || body.op(v) != Op::Call {
                                return Err(err("invalid dictionary lookup arguments".into()));
                            }
                            if *val != Ty::ERASED {
                                conversion(p, *val, inst.ty).map_err(err)?;
                            }
                            let fallback = args.get(2).map_or(Ty::NONE, |&v| plan.ty(v));
                            conversion(p, fallback, inst.ty).map_err(err)?;
                            if *method == imre_analysis::Member::DictSetDefault {
                                conversion(p, plan.ty(args[1]), *k).map_err(err)?;
                                conversion(p, fallback, *val).map_err(err)?;
                            }
                        }
                        Action::Member(imre_analysis::Member::View(which)) => {
                            if args.len() != 1
                                || body.op(v) != Op::Call
                                || !matches!(p.types.get(inst.ty), Layout::DictView{table,projection,..}
                                if projection==which && *table==input_type() && matches!(p.types.get(*table),Layout::Dict(_,_,crate::Order::Insertion)))
                            {
                                return Err(err(
                                    "dictionary view requires a live ordered mapping".into()
                                ));
                            }
                        }
                        Action::Member(method @ imre_analysis::Member::Span(bound)) => {
                            let keys = match body.op(v) {
                                Op::Call | Op::Pull(None) => &[][..],
                                Op::CallNamed(k) | Op::Pull(Some(k)) => {
                                    p.program.keywords[k.index()].as_slice()
                                }
                                _ => {
                                    return Err(
                                        err("bound sequence operation without call".into()),
                                    );
                                }
                            };
                            let receiver = Ty::span_receiver(*bound);
                            bound.bind(p.program, &args[1..], keys).map_err(err)?;
                            let valid = if matches!(body.op(v), Op::Pull(_)) {
                                bound.op.result() == imre_analysis::SpanResult::Parts
                                    && a.adapters.get(&site)
                                        == Some(&imre_analysis::Adapter::Parts(*bound))
                                    && matches!(p.types.get(inst.ty),Layout::Iterator{source:crate::Traversal::Parts(m),item,..} if m==bound && *item==receiver)
                            } else {
                                p.types.get(inst.ty).exact_kind() == Some(bound.result())
                            };
                            if p.types.get(input_type())
                                != &Layout::Target(Kind::Member(*method), receiver)
                                || !valid
                            {
                                return Err(err("invalid bound sequence call ABI".into()));
                            }
                            if let Layout::List(item, extent) = p.types.get(inst.ty) {
                                if *extent != crate::Extent::Resizable {
                                    return Err(err("split needs growable storage".into()));
                                }
                                conversion(p, receiver, *item).map_err(err)?;
                            }
                        }
                        Action::ImportAll(module) => {
                            if body.op(v) != Op::ImportAll
                                || frame.fact(body.args(v)[0]).kind() != Some(Kind::Module(*module))
                                || inst.ty != Ty::NONE
                            {
                                return Err(err("invalid wildcard operation".into()));
                            }
                            let source = p
                                .program
                                .modules
                                .get(module)
                                .ok_or_else(|| err("unknown wildcard source".into()))?;
                            if !p.program.star_sources.contains_key(&source.file) {
                                return Err(err("missing wildcard source".into()));
                            }
                            for &name in a.export_names(p.program, source.file) {
                                let src = Place::Global(source.file, name);
                                let dst = Place::Global(p.program.function(f).file, name);
                                if let Some(&from) = p.slots.get(&src) {
                                    let to = p.slots.get(&dst).ok_or_else(|| {
                                        err("inconsistent wildcard storage".into())
                                    })?;
                                    conversion(p, from, *to).map_err(err)?;
                                } else if p.program.star_sources[&source.file].is_none() {
                                    return Err(err("missing implicit source slot".into()));
                                }
                            }
                        }
                        Action::Import {
                            module,
                            conditional,
                        } => {
                            let m = &p.program.modules[module];
                            if p.bodies[m.init.index()].is_none() {
                                return Err(err("module has no native initializer".into()));
                            }
                            // Import tokens need their logical identity for type() and
                            // is, even though a module carries no dynamic payload.
                            if p.types.get(inst.ty)
                                != &Layout::Target(Kind::Module(*module), Ty::ERASED)
                            {
                                return Err(err("import does not produce its module token".into()));
                            }
                            if let Some((parent, leaf)) = m.parent {
                                let place = Place::Global(parent, leaf);
                                if p.slots.get(&place) != Some(&inst.ty) || !p.needs_flag(place) {
                                    return Err(err(
                                        "submodule publication requires a distinct binding".into(),
                                    ));
                                }
                            } else if *conditional {
                                return Err(err("conditional import needs a package".into()));
                            }
                        }
                        Action::Cell => {
                            if matches!(p.types.get(inst.ty), Layout::Frozen(_))
                                && !a.immutable_cells.contains_key(&site)
                            {
                                return Err(err("binding lacks an initialization proof".into()));
                            }
                            if !matches!(p.types.get(inst.ty), Layout::Cell(_) | Layout::Frozen(_))
                                || !matches!(body.op(v), Op::Cell(_))
                            {
                                return Err(err("expected allocation of a lexical cell".into()));
                            }
                        }
                        Action::Capture(slot) => {
                            if !matches!((*slot,body.op(v)),(Place::Capture(d,n),Op::Capture(key)) if d==p.program.versions.definition(f) && n==key)
                                || p.environment(f).is_none()
                                || p.slots.get(slot) != Some(&inst.ty)
                                || !matches!(
                                    p.types.get(inst.ty),
                                    Layout::Cell(_) | Layout::Frozen(_)
                                )
                            {
                                return Err(err("invalid environment field".into()));
                            }
                        }
                        Action::ReadCell | Action::StoreCell | Action::DeleteCell => {
                            let storage = p.types.get(plan.ty(args[0]));
                            if matches!(storage, Layout::Frozen(_))
                                && (matches!(inst.action, Action::DeleteCell)
                                    || matches!(inst.action, Action::StoreCell)
                                        && a.immutable_cells
                                            .get(&imre_analysis::Site::new(f, args[0]))
                                            != Some(&v))
                            {
                                return Err(err("invalid mutation of a frozen binding".into()));
                            }
                            let (Layout::Cell(value) | Layout::Frozen(value)) = storage else {
                                return Err(err("expected cell handle".into()));
                            };
                            match inst.action {
                                Action::ReadCell if *value != Ty::ERASED => {
                                    conversion(p, *value, inst.ty).map_err(err)?
                                }
                                Action::StoreCell => {
                                    conversion(p, plan.ty(args[1]), *value).map_err(err)?
                                }
                                _ => (),
                            }
                        }
                        Action::Function(target) => {
                            let ty = p.environment(*target).unwrap_or(Ty::ERASED);
                            if *p.types.get(inst.ty) != Layout::Target(Kind::Function(*target), ty)
                                || a.needs_environment(p.program, *target) != (ty != Ty::ERASED)
                            {
                                return Err(err("invalid function environment".into()));
                            }
                            let def = p.program.function(*target);
                            if p.direct_environment(*target)
                                && (a.observed_functions.contains(target)
                                    || !def.defaults.is_empty()
                                    || def.captures.len() != 1
                                    || p.slots.get(&Place::Capture(*target, def.captures[0]))
                                        != Some(&ty))
                            {
                                return Err(err("invalid direct environment".into()));
                            }
                            let fields = def
                                .defaults
                                .iter()
                                .map(|&n| Place::Default(*target, n))
                                .chain(def.captures.iter().map(|&n| Place::Capture(*target, n)));
                            for (&v, slot) in args.iter().zip(fields) {
                                let dst = p
                                    .slots
                                    .get(&slot)
                                    .ok_or_else(|| err("missing function field".into()))?;
                                conversion(p, plan.ty(v), *dst).map_err(err)?;
                            }
                        }
                        Action::Rejected(target) => {
                            if !matches!(body.op(v), Op::Call | Op::CallNamed(_))
                                || !a.rejected.contains_key(&(site, *target))
                                || !matches!(p.types.get(input_type()), Layout::Target(kind, _) if kind == target)
                            {
                                return Err(err("invalid rejected signature".into()));
                            }
                        }
                        Action::MakeProperty(_)
                        | Action::PropertyMember(_)
                        | Action::PropertyAccess { .. } => {
                            p.verify_property(site, input_type(), inst).map_err(err)?;
                        }
                        Action::FunctionField(owner) => {
                            let (Op::Get(n) | Op::Set(n) | Op::Delete(n)) = body.op(v) else {
                                return Err(err("invalid function key operation".into()));
                            };
                            let Layout::Target(kind, _) = *p.types.get(input_type()) else {
                                return Err(err("non-function receiver".into()));
                            };
                            if imre_analysis::FunctionView::field(kind, p.program.name(n))
                                != Some(*owner)
                            {
                                return Err(err("incorrect function attribute owner".into()));
                            }
                            let doc = p.program.name(n) == "__doc__";
                            let slot = p.slots.get(&Place::FunctionField(*owner, n)).copied();
                            if slot.is_some()
                                && (p.direct_environment(*owner)
                                    || (!a.unique_functions.contains(owner)
                                        && p.environment(*owner).is_none()))
                            {
                                return Err(err("no storage for per-function fields".into()));
                            }
                            if matches!(body.op(v), Op::Get(_)) {
                                if let Some(ty) = slot {
                                    conversion(p, ty, inst.ty).map_err(err)?;
                                }
                                if doc {
                                    let initial = if p.program.docstring(*owner).is_some() {
                                        Ty::TEXT
                                    } else {
                                        Ty::NONE
                                    };
                                    conversion(p, initial, inst.ty).map_err(err)?;
                                }
                            } else {
                                if inst.ty != Ty::NONE {
                                    return Err(err("invalid function write result".into()));
                                }
                                if matches!(kind, Kind::Function(_)) && (doc || args.len() == 2) {
                                    let ty =
                                        slot.ok_or_else(|| err("missing function field".into()))?;
                                    conversion(
                                        p,
                                        args.get(1).map_or(Ty::NONE, |&x| plan.ty(x)),
                                        ty,
                                    )
                                    .map_err(err)?;
                                }
                            }
                        }
                        Action::FunctionAttribute(view) => {
                            let (Op::Get(n), Layout::Target(k, _)) =
                                (body.op(v), p.types.get(input_type()))
                            else {
                                return Err(err("invalid descriptor attribute".into()));
                            };
                            if imre_analysis::FunctionView::attribute(*k, p.program.name(n))
                                != Some(*view)
                            {
                                return Err(err("inconsistent descriptor attribute".into()));
                            }
                            let binding =
                                p.types.binding(*view, input_type(), inst.ty).map_err(err)?;
                            conversion(p, binding.ty, inst.ty).map_err(err)?;
                        }
                        Action::Native(b)
                            if let Some(view) = imre_analysis::FunctionView::constructor(*b) =>
                        {
                            let [_, value] = args else {
                                return Err(err("method wrapper requires one argument".into()));
                            };
                            let check = |part| {
                                if !matches!(
                                    p.types.get(part),
                                    Layout::Target(Kind::Function(_), _)
                                ) {
                                    return Err(err("method wrapper requires a function".into()));
                                }
                                let binding = p.types.binding(view, part, inst.ty).map_err(err)?;
                                conversion(p, binding.ty, inst.ty).map_err(err)
                            };
                            if let Layout::Variant(arms) = p.types.get(plan.ty(*value)) {
                                for &(_, part) in arms {
                                    check(part)?;
                                }
                            } else {
                                check(plan.ty(*value))?;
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
                            if *p.types.get(inst.ty) != Layout::Target(Kind::Class(*c), Ty::ERASED)
                                || a.hierarchy.order(*c).first() != Some(c)
                            {
                                return Err(err("class has no resolved runtime identity".into()));
                            }
                            for (&n, &v) in info.members.iter().zip(&args[info.base_count..]) {
                                let key = Place::ClassMember(*c, n);
                                let check = |part| {
                                    if part == Ty::UNBOUND {
                                        if !p.needs_flag(key) {
                                            return Err(err(
                                                "absent class member marked present".into()
                                            ));
                                        }
                                        return Ok(());
                                    }
                                    let Some(&storage) = p.slots.get(&key) else {
                                        return Err(err("missing class member storage".into()));
                                    };
                                    let view =
                                        imre_analysis::FunctionView::publish(p.program.name(n));
                                    let binding =
                                        p.types.binding(view, part, storage).map_err(err)?;
                                    conversion(p, binding.ty, storage).map_err(err)
                                };
                                if let Layout::Variant(arms) = p.types.get(plan.ty(v)) {
                                    for &(_, part) in arms {
                                        check(part)?;
                                    }
                                } else {
                                    check(plan.ty(v))?;
                                }
                            }
                        }
                        Action::Lookup { candidates, .. } => {
                            if let Op::Special(op) = body.op(v) {
                                let (Layout::Record(c) | Layout::Nullable(c)) =
                                    p.types.get(input_type())
                                else {
                                    return Err(err("protocol on non-record".into()));
                                };
                                if candidates.len() != 1
                                    || a.protocol(p.program, *c, op)
                                        != imre_analysis::Resolution::Fixed(candidates[0])
                                {
                                    return Err(err(
                                        "implicit method does not match its class slot".into(),
                                    ));
                                }
                            }
                            if candidates.is_empty() {
                                return Err(err("empty lookup".into()));
                            }
                            for step in candidates {
                                let Some(&ty) = p.slots.get(step) else {
                                    return Err(err("unallocated lookup candidate".into()));
                                };
                                let check = |part| {
                                    let binding = p
                                        .types
                                        .member_binding(*step, input_type(), part, inst.ty)
                                        .map_err(err)?;
                                    if matches!(
                                        binding.operand,
                                        crate::FunctionOperand::Instance
                                            | crate::FunctionOperand::Pair
                                    ) {
                                        conversion(p, input_type(), p.types.receiver(binding.ty))
                                            .map_err(err)?;
                                    }
                                    conversion(p, binding.ty, inst.ty).map_err(err)
                                };
                                if let Layout::Variant(arms) = p.types.get(ty) {
                                    for &(_, part) in arms {
                                        check(part)?;
                                    }
                                } else {
                                    check(ty)?;
                                }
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
                                if matches!(body.op(v), Op::LoadGlobal(_))
                                    && let [outer] = args
                                {
                                    conversion(p, plan.ty(*outer), inst.ty).map_err(err)?;
                                }
                            } else {
                                conversion(p, plan.ty(*args.last().unwrap()), storage)
                                    .map_err(err)?;
                            }
                        }
                        Action::Direct(call) | Action::New(_, Some(call)) => {
                            let agrees = match *p.types.get(input_type()) {
                                Layout::Target(k, _) => k == call.target,
                                Layout::Record(c) => call.target == Kind::Record(c),
                                _ => false,
                            };
                            if !agrees
                                || !frame
                                    .calls
                                    .get(&v)
                                    .is_some_and(|calls| calls.contains(call))
                            {
                                return Err(err("call does not match selected target".into()));
                            }
                            let Some(target) = p.bodies[call.callee.index()].as_ref() else {
                                return Err(err("missing callee body".into()));
                            };
                            p.context(call, input_type()).map_err(err)?;
                            let params = p.program.function(call.callee).body.params(Body::ENTRY);
                            if params.len() != call.inputs.len() {
                                return Err(err("unbound call parameters".into()));
                            }
                            let source_ty = |input| match input {
                                Input::Value(value) => Ok(plan.ty(value)),
                                Input::Instance => Ok(inst.ty),
                                Input::Receiver => Ok(p.types.receiver(input_type())),
                                _ => Err(err("invalid positional argument".into())),
                            };
                            for (&input, &param) in call.inputs.iter().zip(params) {
                                let dst = target.ty(param);
                                let src = match input {
                                    Input::Value(_)
                                        if dst == Ty::ERASED
                                            && a.frame(call.callee).erased_return()
                                                == Some(param) =>
                                    {
                                        if target.result != Ty::ERASED
                                            || a.frame(call.callee).returned_value(call).is_none()
                                        {
                                            return Err(err("erased passthrough requires an available caller value".into()));
                                        }
                                        continue;
                                    }
                                    Input::Varargs | Input::Kwargs if dst == Ty::ERASED => {
                                        if !p.program.function(call.callee).unused_pack(param) {
                                            return Err(err("erased a live argument pack".into()));
                                        }
                                        continue;
                                    }
                                    Input::Varargs => {
                                        let Layout::Tuple(parts) = p.types.get(dst) else {
                                            return Err(
                                                err("positional pack needs a tuple".into()),
                                            );
                                        };
                                        if parts.len() != call.positional().len() {
                                            return Err(err(
                                                "positional pack length mismatch".into()
                                            ));
                                        }
                                        for (&item, &ty) in call.positional().iter().zip(parts) {
                                            conversion(p, source_ty(item)?, ty).map_err(err)?;
                                        }
                                        continue;
                                    }
                                    Input::Kwargs => {
                                        let Layout::Dict(key, value, _) = p.types.get(dst) else {
                                            return Err(err(
                                                "keyword pack needs a dictionary".into()
                                            ));
                                        };
                                        for &(_, v) in call.keywords() {
                                            conversion(p, Ty::TEXT, *key).map_err(err)?;
                                            conversion(p, plan.ty(v), *value).map_err(err)?;
                                        }
                                        continue;
                                    }
                                    Input::Value(_) | Input::Instance | Input::Receiver => {
                                        source_ty(input)?
                                    }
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
                                let src = a
                                    .frame(call.callee)
                                    .returned_value(call)
                                    .map_or(target.result, |v| plan.ty(v));
                                conversion(p, src, inst.ty).map_err(err)?;
                            }
                        }
                        Action::Section(plan_section) => {
                            use imre_analysis::Section;
                            if a.sections.get(&site) != Some(plan_section.as_ref())
                                || args.len() < 2
                                || !matches!(p.types.get(plan.ty(args[1])), Layout::Slice(fields) if fields.len()==3)
                            {
                                return Err(err("missing section proof".into()));
                            }
                            let valid = match (
                                plan_section.as_ref(),
                                body.op(v),
                                p.types.get(plan.ty(args[0])),
                                p.types.get(inst.ty),
                            ) {
                                (Section::List, Op::Index, Layout::List(..), Layout::List(..))
                                | (Section::Arguments, Op::Index, Layout::Argv, Layout::List(..))
                                | (Section::Span { .. }, Op::Index, Layout::Text, Layout::Text)
                                | (Section::Span { .. }, Op::Index, Layout::Bytes, Layout::Bytes)
                                | (
                                    Section::Replace,
                                    Op::SetIndex,
                                    Layout::List(..),
                                    Layout::None,
                                )
                                | (
                                    Section::Delete,
                                    Op::DeleteIndex,
                                    Layout::List(..),
                                    Layout::None,
                                )
                                | (
                                    Section::InvalidStep,
                                    Op::Index,
                                    Layout::Tuple(_),
                                    Layout::None,
                                ) => true,
                                (
                                    Section::Tuple(indices),
                                    Op::Index,
                                    Layout::Tuple(src),
                                    Layout::Tuple(dst),
                                ) => {
                                    indices.len() == dst.len()
                                        && indices.iter().zip(dst).all(|(&i, &to)| {
                                            src.get(i as usize).is_some_and(|&from| {
                                                p.types.bridge(from, to).is_some()
                                            })
                                        })
                                }
                                _ => false,
                            };
                            if !valid {
                                return Err(err("invalid section layout".into()));
                            }
                        }
                        Action::Constant(c) => {
                            if !matches!(body.op(v), Op::Get(_) | Op::From(_))
                                || a.projections.get(&site)
                                    != Some(&imre_analysis::Projection::Constant(*c))
                            {
                                return Err(
                                    err("constant projection has no matching proof".into()),
                                );
                            }
                            check_constant(p, *c, inst.ty).map_err(err)?;
                        }
                        Action::Project(i) if matches!(body.op(v), Op::Get(_)) => {
                            let (Layout::Tuple(fields) | Layout::Slice(fields)) =
                                p.types.get(plan.ty(args[0]))
                            else {
                                return Err(err(
                                    "named projection requires a fixed field layout".into()
                                ));
                            };
                            let Some(&field) = fields.get(*i as usize) else {
                                return Err(err("named projection is out of bounds".into()));
                            };
                            if a.projections.get(&site)
                                != Some(&imre_analysis::Projection::Element(*i))
                            {
                                return Err(err("missing named projection proof".into()));
                            }
                            conversion(p, field, inst.ty).map_err(err)?;
                        }
                        Action::Fallback => {
                            if body.op(v) != Op::Fallback {
                                return Err(err("unexpected fallback".into()));
                            }
                            let initial = plan.ty(args[0]);
                            let check = |ty| {
                                if ty == Ty::UNBOUND {
                                    conversion(p, plan.ty(args[1]), inst.ty)
                                } else {
                                    conversion(p, ty, inst.ty)
                                }
                            };
                            if let Layout::Variant(tags) = p.types.get(initial) {
                                for &(_, ty) in tags.iter() {
                                    check(ty).map_err(err)?;
                                }
                            } else {
                                check(initial).map_err(err)?;
                            }
                        }
                        Action::Local(_) if plan.ty(args[0]) != Ty::UNBOUND => {
                            conversion(p, plan.ty(args[0]), inst.ty).map_err(err)?;
                        }
                        Action::Output if body.op(v) != Op::Output || inst.ty != Ty::NONE => {
                            return Err(err("invalid output action".into()));
                        }
                        Action::Require(rule) => {
                            let expected = match rule {
                                imre_ir::Contract::Bool => Ty::BOOL,
                                imre_ir::Contract::Length => Ty::WORD,
                                imre_ir::Contract::Text(_)
                                | imre_ir::Contract::Delimiter { .. } => Ty::TEXT,
                            };
                            if body.op(v) != Op::Require(*rule) || inst.ty != expected {
                                return Err(err("invalid protocol result check".into()));
                            }
                        }
                        Action::Format(mode) => {
                            if body.op(v) != Op::Format(*mode) || inst.ty != Ty::TEXT {
                                return Err(err("invalid formatted value".into()));
                            }
                        }
                        Action::Bytes(id) => {
                            if body.op(v) != Op::Bytes(*id)
                                || inst.ty != Ty::BYTES
                                || !p.program.bytes.contains(*id)
                            {
                                return Err(err("invalid bytes constant".into()));
                            }
                        }
                        Action::JoinSpan => {
                            if !inst.ty.span()
                                || (body.op(v) == Op::JoinText && inst.ty != Ty::TEXT)
                                || args.iter().any(|&v| plan.ty(v) != inst.ty)
                            {
                                return Err(err("concatenation requires homogeneous spans".into()));
                            }
                        }
                        Action::RepeatSpan => {
                            if !inst.ty.span()
                                || args.len() != 2
                                || !matches!((plan.ty(args[0]),plan.ty(args[1])),(x,y) if (x==inst.ty && y.integer()) || (y==inst.ty && x.integer()))
                            {
                                return Err(err("expected one span and one integer".into()));
                            }
                        }
                        Action::Matches(c) => {
                            if body.op(v).tested() != Some(*c) || inst.ty != Ty::BOOL {
                                return Err(err("invalid alternative test".into()));
                            }
                        }
                        Action::Magnitude(c) => {
                            if body.op(v) != Op::Magnitude(*c)
                                || !matches!(
                                    c,
                                    Compare::Eq
                                        | Compare::Ne
                                        | Compare::Lt
                                        | Compare::Le
                                        | Compare::Gt
                                        | Compare::Ge
                                )
                                || plan.ty(args[0]) != Ty::COMPLEX
                                || !frame.fact(args[1]).lossless_real()
                                || !(plan.ty(args[1]) == Ty::FLOAT || plan.ty(args[1]).integer())
                                || inst.ty != Ty::BOOL
                            {
                                return Err(err("invalid magnitude predicate".into()));
                            }
                        }
                        Action::FitsIndex(max) => {
                            if body.op(v) != Op::FitsIndex(*max)
                                || !plan.ty(args[0]).integer()
                                || inst.ty != Ty::BOOL
                            {
                                return Err(err("invalid integer guard".into()));
                            }
                        }
                        Action::Sequence(action) => {
                            let valid = if let [x, y] = args
                                && let (Some(l), Some(r)) =
                                    (frame.fact(*x).kind(), frame.fact(*y).kind())
                            {
                                imre_analysis::ListOp::resolve(body.op(v), l, r) == Some(*action)
                            } else {
                                false
                            };
                            if !valid || action.in_place() && inst.ty != plan.ty(args[0]) {
                                return Err(err("invalid sequence action or alias".into()));
                            }
                            let Layout::List(dest, _) = p.types.get(inst.ty) else {
                                return Err(err("sequence must produce a list".into()));
                            };
                            for (i, &arg) in args.iter().enumerate() {
                                if action.both() || i == action.source() {
                                    let Layout::List(item, _) = p.types.get(plan.ty(arg)) else {
                                        return Err(err("expected list payload".into()));
                                    };
                                    if *item != Ty::ERASED {
                                        conversion(p, *item, *dest).map_err(err)?;
                                    }
                                } else if !plan.ty(arg).integer() {
                                    return Err(err("list repetition requires integer".into()));
                                }
                            }
                        }
                        Action::ListBuilder(hint) => {
                            if body.op(v) != Op::ListBuilder
                                || !matches!(p.types.get(inst.ty), Layout::List(..))
                                || !match hint {
                                    crate::Hint::DenseRange => {
                                        dense.contains(&v)
                                            && matches!(
                                                p.types.get(plan.ty(args[0])),
                                                Layout::Range(Ty::WORD)
                                            )
                                    }
                                    _ => {
                                        *hint
                                            == crate::Hint::for_source(
                                                p.types.get(plan.ty(args[0])),
                                            )
                                    }
                                }
                            {
                                return Err(err("invalid list construction hint".into()));
                            }
                        }
                        Action::Binary(bin, path) => {
                            if !matches!(body.op(v),Op::Binary(b)|Op::Augment(b) if b==*bin)
                                || p.types
                                    .binary_path(*bin, plan.ty(args[0]), plan.ty(args[1]), inst.ty)
                                    .map_err(err)?
                                    .refined(*bin, frame.fact(args[0]), frame.fact(args[1]))
                                    != *path
                            {
                                return Err(err(
                                    "arithmetic plan disagrees with its operands".into()
                                ));
                            }
                            if matches!(path, NumberPath::Word | NumberPath::UnsignedDivision)
                                && !a.policy.wrap()
                                && !frame.fact(v).interval.word()
                            {
                                return Err(err("unproved native integer operation".into()));
                            }
                        }
                        Action::Iterator => {
                            use crate::Traversal;
                            use imre_analysis::Adapter;
                            let Layout::Iterator {
                                source,
                                item,
                                class,
                            } = p.types.get(inst.ty)
                            else {
                                return Err(err("invalid iterator storage".into()));
                            };
                            if let Some(obs) = a.cursor_classes.get(&site)
                                && class.is_none_or(|c| c.combine(*obs) != Some(c))
                            {
                                return Err(err("cursor loses an observable class".into()));
                            }
                            let lanes = match (a.adapters.get(&site), source) {
                                (None, Traversal::Sequence(_)) => &args[args.len() - 1..],
                                (
                                    Some(Adapter::Map(f)),
                                    Traversal::Map {
                                        apply,
                                        callback,
                                        strict,
                                        inputs,
                                    },
                                ) if f == apply
                                    && body.op(v) == Op::Map(*apply)
                                    && plan.ty(args[1]) == Ty::BOOL
                                    && strict
                                        .is_none_or(|x| frame.fact(args[1]).truth() == Some(x)) =>
                                {
                                    conversion(p, plan.ty(args[0]), *callback).map_err(err)?;
                                    let params =
                                        p.program.function(*apply).body.params(Body::ENTRY);
                                    if params.len() != inputs.len() + 1
                                        || inputs.iter().any(|&t| {
                                            !matches!(p.types.get(t), Layout::Iterator { .. })
                                        })
                                    {
                                        return Err(err("map input or arity mismatch".into()));
                                    }
                                    if a.frame(*apply).reachable() {
                                        if p.environment(*apply).is_some()
                                            || p.result_buffer(*apply).is_some()
                                        {
                                            return Err(err(
                                                "unexpected implicit map argument".into()
                                            ));
                                        }
                                        let callee = p.body(*apply);
                                        conversion(p, *callback, callee.ty(params[0]))
                                            .map_err(err)?;
                                        for (&lane, &formal) in inputs.iter().zip(&params[1..]) {
                                            let Layout::Iterator { item, .. } = p.types.get(lane)
                                            else {
                                                unreachable!()
                                            };
                                            conversion(p, *item, callee.ty(formal)).map_err(err)?;
                                        }
                                        conversion(p, callee.result, *item).map_err(err)?;
                                    } else if *item != Ty::ERASED {
                                        return Err(
                                            err("unreachable callback has a result".into()),
                                        );
                                    }
                                    &args[2..]
                                }
                                (Some(Adapter::Zip(n)), Traversal::Zip(inputs))
                                    if *n as usize == inputs.len()
                                        && matches!(p.types.get(*item),Layout::Tuple(ts) if ts.len()==inputs.len()) =>
                                {
                                    &args[1..]
                                }
                                (
                                    Some(Adapter::Enumerate),
                                    Traversal::Enumerate { counter, .. },
                                ) if matches!(args.len(), 2 | 3)
                                    && matches!(*counter, Ty::WORD | Ty::INTEGER)
                                    && matches!(p.types.get(*item),Layout::Tuple(ts) if ts.len()==2 && ts[0]==*counter) =>
                                {
                                    &args[1..2]
                                }
                                _ => {
                                    return Err(err(
                                        "cursor storage differs from the analyzed adapter".into(),
                                    ));
                                }
                            };
                            if lanes.len() != source.inputs().len() {
                                return Err(err("inconsistent cursor inputs".into()));
                            }
                            for (&v, &ty) in lanes.iter().zip(source.inputs()) {
                                conversion(p, plan.ty(v), ty).map_err(err)?;
                            }
                        }
                        Action::ReuseIterator => {
                            if !matches!(p.types.get(inst.ty), Layout::Iterator { .. })
                                || args.last().is_none_or(|&v| plan.ty(v) != inst.ty)
                            {
                                return Err(err(
                                    "iter of an iterator must preserve its storage".into()
                                ));
                            }
                        }
                        Action::Advance | Action::Delegate(_) | Action::CloseDelegate => {
                            let Layout::Iterator { item, source, .. } =
                                p.types.get(plan.ty(args[0]))
                            else {
                                return Err(err("advance without an iterator".into()));
                            };
                            if matches!(inst.action, Action::CloseDelegate) {
                                if inst.ty != Ty::NONE {
                                    return Err(err(
                                        "delegated close must discard the result".into()
                                    ));
                                }
                                continue;
                            }
                            let Layout::Step {
                                item: output,
                                completion,
                            } = p.types.get(inst.ty)
                            else {
                                return Err(err("missing step payload".into()));
                            };
                            if output != item {
                                return Err(
                                    err("step payload differs from its cursor item".into()),
                                );
                            }
                            if let Action::Delegate(channel) = inst.action {
                                conversion(p, Ty::NONE, *completion).map_err(err)?;
                                if channel == imre_ir::Resume::Throw
                                    && plan.ty(args[1]) != Ty::EXCEPTION
                                {
                                    return Err(err("throw requires an exception".into()));
                                }
                                if let crate::Traversal::Generator(target) = source {
                                    let g = p
                                        .generators
                                        .get(target)
                                        .ok_or_else(|| err("missing delegated frame".into()))?;
                                    if channel == imre_ir::Resume::Send {
                                        conversion(p, plan.ty(args[1]), g.sent).map_err(err)?;
                                    }
                                    conversion(p, g.completion, *completion).map_err(err)?;
                                } else if *completion != Ty::NONE
                                    && matches!(source, crate::Traversal::Sequence(_))
                                {
                                    return Err(err(
                                        "sequence iterator cannot return a payload".into()
                                    ));
                                }
                            } else if *completion != Ty::NONE {
                                return Err(err("loop step cannot return a payload".into()));
                            }
                        }
                        Action::Completion | Action::Item => {
                            let Layout::Step { item, completion } = p.types.get(plan.ty(args[0]))
                            else {
                                return Err(err("projection without step".into()));
                            };
                            let part = if matches!(inst.action, Action::Completion) {
                                completion
                            } else {
                                item
                            };
                            conversion(p, *part, inst.ty).map_err(err)?;
                        }
                        Action::Parameter if body.op(v) != Op::Param => {
                            return Err(err("invalid block parameter".into()));
                        }
                        _ => (),
                    }
                }
            }
        }
    }
    for (cursor, dest) in p.terminal_paths() {
        let invalid = |msg: String| {
            Problem::new(
                p.program.function(imre_ir::Program::ENTRY).file,
                Default::default(),
                msg,
            )
        };
        let Layout::Iterator { source, .. } = p.types.get(cursor) else {
            return Err(invalid("non-iterator in completion path".into()));
        };
        let source = match source {
            crate::Traversal::Generator(f) => p.generators[f].completion,
            crate::Traversal::Map { apply, .. } if a.frame(*apply).can_raise_stop() => p
                .stop_value
                .ok_or_else(|| invalid("missing callback stop payload".into()))?,
            _ => Ty::NONE,
        };
        conversion(p, source, dest).map_err(invalid)?;
    }
    if !p.store_choices.is_empty() && p.store_choices != crate::predication::select(p) {
        return Err(Problem::new(
            p.program.function(imre_ir::Program::ENTRY).file,
            Default::default(),
            "conditional store lacks a safe previous value or join",
        ));
    }
    Ok(())
}

fn check_constant(p: &Plan<'_>, value: imre_ir::Constant, ty: Ty) -> Result<(), String> {
    use imre_ir::Constant::*;
    match value {
        Float(_) => conversion(p, Ty::FLOAT, ty),
        Integer(_) => conversion(p, Ty::WORD, ty),
        Text(_) => conversion(p, Ty::TEXT, ty),
        Object(id) => {
            let data = p.program.catalog.object(id);
            match p.types.get(ty) {
                Layout::Target(Kind::Namespace(n), Ty::ERASED) if !data.sequence && *n == id => {
                    Ok(())
                }
                Layout::Tuple(parts) if data.sequence && parts.len() == data.fields.len() => {
                    for (&ty, &(_, item)) in parts.iter().zip(&data.fields) {
                        check_constant(p, item, ty)?;
                    }
                    Ok(())
                }
                _ => Err("constant object has incompatible storage".into()),
            }
        }
    }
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
