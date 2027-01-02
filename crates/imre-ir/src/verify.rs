use crate::{BlockId, Body, EdgeId, Graph, Op, Program, Span, Term, Unwind, Value};

/// The graph is also the reusable def-use legality index for consumers.
pub fn verify_body(body: &Body) -> Result<Graph, String> {
    let mut used = vec![false; body.edges().len()];
    let mut handler = vec![false; body.edges().len()];
    let mut resume = vec![false; body.edges().len()];
    let valid = |v: Value| v.index() < body.values().len();
    let mut edge = |e: EdgeId| -> Result<(), String> {
        let Some(seen) = used.get_mut(e.index()) else {
            return Err(format!("invalid edge {e:?}"));
        };
        if std::mem::replace(seen, true) {
            return Err(format!("repeated edge {e:?}"));
        }
        let b = body.target(e);
        if b == Body::ENTRY || b.index() >= body.blocks().len() {
            return Err(format!("invalid target {b:?} of {e:?}"));
        }
        if body.params(b).len() != body.inputs(e).len() {
            return Err(format!("edge argument count mismatch on {e:?}"));
        }
        Ok(())
    };

    for b in body.blocks() {
        for &v in body.ops(b) {
            let inst = body.inst(v);
            if inst.op == Op::Param || !inst.op.accepts(body.args(v).len()) {
                return Err(format!("illegal opcode or arity at {v:?}"));
            }
            if inst.op.fallible() == (inst.unwind == Unwind::Infallible) {
                return Err(format!("incorrect exception continuation at {v:?}"));
            }
            if let Unwind::Handler(e) = inst.unwind {
                edge(e)?;
                handler[e.index()] = true;
            }
        }
        for e in body.term(b).edges() {
            edge(e)?;
        }
        if let Term::Raise {
            handler: Some(e), ..
        } = body.term(b)
        {
            handler[e.index()] = true;
        }
        if let Term::Yield {
            resume: ok,
            throw,
            close,
            ..
        } = body.term(b)
        {
            if !body.is_generator() {
                return Err(format!("yield in non-generator at {b:?}"));
            }
            handler[throw.index()] = true;
            // close() injects GeneratorExit at the suspension.
            handler[close.index()] = true;
            resume[ok.index()] = true;
        }
    }
    if used.contains(&false) {
        return Err("orphan edge".into());
    }

    let mut graph = Graph::compute(body)?;
    for &(v, error) in body.contexts() {
        if !valid(v)
            || !body.op(v).can_observe_context()
            || !valid(error)
            || body.op(error) != Op::Exception
            || !graph.available_before(error, v)
        {
            return Err(format!("active exception unavailable at {v:?}"));
        }
        graph.note_use(error, Some(v));
    }
    for e in body.edges() {
        for &v in body.inputs(e) {
            if !valid(v) || !graph.available_on(v, e) {
                return Err(format!("{v:?} does not dominate {e:?}"));
            }
            graph.note_use(v, None);
        }
    }
    for b in body.blocks() {
        for &v in body.ops(b) {
            let args = body.args(v);
            for &arg in args {
                if !valid(arg) || !graph.available_before(arg, v) {
                    return Err(format!("{arg:?} does not dominate {v:?}"));
                }
                graph.note_use(arg, Some(v));
            }
            let preds = graph.incoming(b);
            match body.op(v) {
                Op::Exception if preds.is_empty() || !preds.iter().all(|e| handler[e.index()]) => {
                    return Err(format!("exception outside handler in {b:?}"));
                }
                Op::Traceback | Op::EndHandler if body.op(args[0]) != Op::Exception => {
                    return Err(format!(
                        "exception operation without handler error at {v:?}"
                    ));
                }
                Op::Project(i) if !matches!(body.op(args[0]),Op::Unpack(n) if i<n) => {
                    return Err(format!("projection outside guarded unpack at {v:?}"));
                }
                Op::Sent if preds.is_empty() || !preds.iter().all(|e| resume[e.index()]) => {
                    return Err(format!("sent value outside resume in {b:?}"));
                }
                Op::Ready | Op::Item
                    if !matches!(body.op(args[0]), Op::Advance | Op::Delegate(_)) =>
                {
                    return Err(format!("invalid step projection at {v:?}"));
                }
                Op::Completion
                    if !matches!(body.op(args[0]), Op::Delegate(_))
                        || !projection_edge(body, &graph, b, args[0], false) =>
                {
                    return Err(format!("completion without delegation exhaustion at {v:?}"));
                }
                Op::Item if !projection_edge(body, &graph, b, args[0], true) => {
                    return Err(format!("item without success edge at {v:?}"));
                }
                _ => (),
            }
        }
        if let Some(v) = body.term(b).operand() {
            if !valid(v) || !graph.available_at_end(v, b) {
                return Err(format!("{v:?} does not dominate terminator of {b:?}"));
            }
            graph.note_use(v, None);
        }
    }
    Ok(graph)
}

// The two payloads can overlap in storage. Each projection must follow
// the corresponding edge of a readiness test on this exact step.
fn projection_edge(body: &Body, graph: &Graph, b: BlockId, step: Value, ready: bool) -> bool {
    !graph.incoming(b).is_empty()
        && graph.incoming(b).iter().all(|&edge| {
            matches!(body.term(graph.source(edge)), Term::Branch { condition, yes, no }
            if (if ready { yes } else { no }) == edge && body.values().len() > condition.index()
                && body.op(condition) == Op::Ready && body.args(condition) == [step])
        })
}

pub fn verify(program: &Program) -> Result<(), String> {
    program.versions.verify(program)?;
    let names = &program.names;
    if program.functions.is_empty()
        || !program.function(Program::ENTRY).params.is_empty()
        || program.function(Program::ENTRY).body.is_generator()
    {
        return Err("missing parameterless module entry".into());
    }
    for &name in &program.deferred {
        if !names.contains(name) || program.modules.contains_key(&name) {
            return Err("invalid deferred module target".into());
        }
    }
    for (&file, explicit) in &program.star_sources {
        if !program.modules.values().any(|m| m.file == file)
            || explicit
                .as_deref()
                .is_some_and(|keys| keys.iter().any(|&n| !names.contains(n)))
        {
            return Err("invalid wildcard export declaration".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (&name, m) in &program.modules {
        let valid = names.contains(name)
            && seen.insert(m.file)
            && program.functions.get(m.init.index()).is_some_and(|fun| {
                fun.file == m.file
                    && fun.name == name
                    && !fun.body.is_generator()
                    && fun.params.is_empty()
                    && fun.captures.is_empty()
            })
            && m.parent.is_none_or(|(parent, child)| {
                names.contains(child)
                    && program
                        .name(name)
                        .rsplit_once('.')
                        .is_some_and(|(prefix, leaf)| {
                            leaf == program.name(child)
                                && names
                                    .find(prefix)
                                    .and_then(|key| program.modules.get(&key))
                                    .is_some_and(|owner| owner.file == parent && owner.package)
                        })
            });
        if !valid {
            return Err("invalid module initializer or parent".into());
        }
    }
    for (&f, &doc) in &program.docstrings {
        if f.index() >= program.functions.len()
            || program.versions.definition(f) != f
            || !names.contains(doc)
        {
            return Err("invalid docstring declaration".into());
        }
    }
    for class in &program.classes {
        let mut seen = std::collections::HashSet::new();
        if !names.contains(class.name)
            || !names.contains(class.qualname)
            || class.file.index() >= program.files.len()
            || class.native.is_some_and(|native| match native {
                crate::NativeClass::Syntax(kind) => {
                    program.module_name(class.file) != Some("_ast")
                        || program.name(class.name) != kind.schema().name
                        || class.qualname != class.name
                        || class.base_count != usize::from(kind != crate::syntax::Kind::Ast)
                }
            })
            || class
                .members
                .iter()
                .any(|&n| !names.contains(n) || !seen.insert(n))
        {
            return Err("invalid class member".into());
        }
    }
    for keys in &program.keywords {
        let mut seen = std::collections::HashSet::new();
        if keys.iter().any(|&k| !names.contains(k) || !seen.insert(k)) {
            return Err("invalid or repeated keyword name".into());
        }
    }

    for fun in &program.functions {
        verify_function(program, fun)?;
    }
    Ok(())
}

fn verify_function(program: &Program, fun: &crate::Function) -> Result<(), String> {
    let names = &program.names;
    let Some(file) = program.files.get(fun.file.index()) else {
        return Err("invalid file".into());
    };
    let span_ok = |s: Span| file.text.get(s.range()).is_some();
    let body = &fun.body;
    let mut defaults = fun.defaults.iter().peekable();
    let mut optional = false;
    let mut previous = None;
    for (i, param) in fun.params.iter().enumerate() {
        let mode = param.mode;
        let default = defaults.next_if_eq(&&param.name).is_some();
        if !names.contains(param.name)
            || fun.params[..i].iter().any(|p| p.name == param.name)
            || previous.is_some_and(|prev| mode < prev || mode.packed() && mode == prev)
            || (mode.packed() && default)
            || (mode.positional() && optional && !default)
        {
            return Err("invalid parameter declaration".into());
        }
        previous = Some(mode);
        optional |= default;
    }
    if !names.contains(fun.name)
        || fun.params.len() != body.params(Body::ENTRY).len()
        || defaults.next().is_some()
    {
        return Err("invalid function signature".into());
    }
    if fun.captures.iter().enumerate().any(|(i, n)| {
        !names.contains(*n)
            || fun.captures[..i].contains(n)
            || fun.params.iter().any(|p| p.name == *n)
    }) {
        return Err("invalid lexical interface".into());
    }
    if body.blocks().any(|b| !span_ok(body.end_span(b))) {
        return Err("invalid terminator span".into());
    }
    verify_body(body).map_err(|e| format!("{}: {e}", program.name(fun.name)))?;
    let mut captures = std::collections::HashSet::new();
    let mut references = false;
    for v in body.values() {
        let op = body.op(v);
        if !span_ok(body.span(v)) || op.symbol().is_some_and(|s| !names.contains(s)) {
            return Err(format!("invalid source span or symbol at {v:?}"));
        }
        match op {
            Op::Bytes(b) if !program.bytes.contains(b) => {
                return Err("invalid bytes literal".into());
            }
            Op::Capture(n) => {
                if !fun.captures.contains(&n)
                    || !captures.insert(n)
                    || !body.ops(Body::ENTRY).contains(&v)
                {
                    return Err("invalid capture declaration".into());
                }
                references = true;
            }
            Op::Cell(_) | Op::ReadCell | Op::StoreCell | Op::DeleteCell => references = true,
            Op::ImportAll
                if !matches!(body.op(body.args(v)[0]), Op::Import(_))
                    || program
                        .modules
                        .get(&fun.name)
                        .is_none_or(|m| m.file != fun.file) =>
            {
                return Err("wildcard import needs a module initializer and an import".into());
            }
            Op::ImportChild(n)
                if !program.deferred.contains(&n)
                    && program.modules.get(&n).is_none_or(|m| m.parent.is_none()) =>
            {
                return Err("missing parent for conditional import".into());
            }
            Op::Function(f)
                if program.versions.definition(f) != f
                    || program.functions.get(f.index()).is_none_or(|fun| {
                        fun.defaults.len() + fun.captures.len() != body.args(v).len()
                    }) =>
            {
                return Err("invalid callee".into());
            }
            Op::Function(f) => references |= !program.function(f).captures.is_empty(),
            Op::CheckPattern(id)
                if program
                    .patterns
                    .get(id.index())
                    .is_none_or(|spec| !program.names.contains(spec.literal)) =>
            {
                return Err("invalid interpolation pattern".into());
            }
            Op::Render(id)
                if program
                    .formats
                    .get(id.index())
                    .is_none_or(|field| !"sdiuoxXceEfFgG".contains(field.code)) =>
            {
                return Err("invalid format field".into());
            }
            Op::IsFunction(f)
                if program.functions.get(f.index()).is_none()
                    || program.versions.definition(f) != f =>
            {
                return Err("invalid function test".into());
            }
            Op::IsRecord(c) if program.classes.get(c.index()).is_none() => {
                return Err("invalid record test".into());
            }
            Op::Class(c)
                if program.classes.get(c.index()).is_none_or(|class| {
                    class.file != fun.file
                        || class.base_count.checked_add(class.members.len())
                            != Some(body.args(v).len())
                }) =>
            {
                return Err("invalid class or namespace operands".into());
            }
            Op::Map(f)
                if program.functions.get(f.index()).is_none_or(|apply| {
                    apply.body.is_generator()
                        || !apply.captures.is_empty()
                        || !apply.defaults.is_empty()
                        || apply.params.len() + 1 != body.args(v).len()
                        || apply
                            .params
                            .iter()
                            .any(|param| param.mode != crate::ParamMode::PositionalOnly)
                }) =>
            {
                return Err("invalid map application signature".into());
            }
            Op::CallNamed(k) | Op::Pull(Some(k))
                if program
                    .keywords
                    .get(k.index())
                    .is_none_or(|keys| keys.len() >= body.args(v).len()) =>
            {
                return Err("invalid keyword arguments".into());
            }
            _ => (),
        }
    }
    if captures.len() != fun.captures.len() {
        return Err("missing capture declaration".into());
    }
    if references {
        for v in body.values() {
            for (i, &arg) in body.args(v).iter().enumerate() {
                let handle = body.op(arg).cell();
                match body.op(v) {
                    Op::Function(f) if i >= program.function(f).defaults.len() => {
                        let def = program.function(f);
                        if handle != Some(def.captures[i - def.defaults.len()]) {
                            return Err("wrong capture on function definition".into());
                        }
                    }
                    Op::ReadCell | Op::DeleteCell | Op::StoreCell if i == 0 => {
                        if handle.is_none() {
                            return Err("expected a cell reference".into());
                        }
                    }
                    _ if handle.is_some() => return Err("cell used as Python value".into()),
                    _ => (),
                }
            }
        }
        if body
            .blocks()
            .filter_map(|b| body.term(b).operand())
            .chain(body.edges().flat_map(|e| body.inputs(e).iter().copied()))
            .any(|v| body.op(v).cell().is_some())
        {
            return Err("cell reference escapes lexical interface".into());
        }
    }
    Ok(())
}

/// Own a verified revision. There is deliberately no DerefMut. Only the
/// checked edits below preserve the proof, including source metadata,
/// exceptional edges, dominance and the validity of dispatch routes.
#[derive(Clone, Debug)]
pub struct VerifiedProgram(Program);

impl std::ops::Deref for VerifiedProgram {
    type Target = Program;
    fn deref(&self) -> &Program {
        &self.0
    }
}

impl VerifiedProgram {
    pub fn new(program: Program) -> Result<Self, String> {
        verify(&program)?;
        Ok(Self(program))
    }
    pub fn into_inner(self) -> Program {
        self.0
    }

    pub fn add_pattern(&mut self, source: crate::Interpolation) -> crate::PatternId {
        let id = crate::PatternId::at(self.0.patterns.len());
        self.0.patterns.push(source);
        id
    }
    pub fn add_field(&mut self, field: crate::RenderSpec) -> crate::RenderId {
        let id = crate::RenderId::at(self.0.formats.len());
        self.0.formats.push(field);
        id
    }

    /// Append-only interning never invalidates existing rows.
    pub fn intern(&mut self, text: &str) -> crate::Symbol {
        self.0.names.intern(text)
    }
    /// A compiler-created callable must satisfy the same invariants as
    /// source functions before it can participate in the next solve.
    pub fn append_function(&mut self, fun: crate::Function) -> Result<crate::Func, String> {
        verify_function(self, &fun)?;
        let f = crate::Func::at(self.functions.len());
        self.0.functions.push(fun);
        Ok(f)
    }
    /// Shares an already verified body and signature. No declaration or
    /// route previously referred to this fresh ID.
    pub fn fork_function(&mut self, f: crate::Func) -> crate::Func {
        self.0.fork_function(f)
    }
    pub fn redirect(
        &mut self,
        caller: crate::Func,
        site: Value,
        target: crate::Func,
    ) -> Result<(), String> {
        let Some(fun) = self.functions.get(caller.index()) else {
            return Err("missing version caller".into());
        };
        self.versions.check_route(
            self,
            &fun.body,
            site,
            self.versions.definition(target),
            target,
        )?;
        self.0.versions.select(caller, site, target);
        Ok(())
    }
    /// An unconditional failure may disconnect entire continuations.
    /// Remove them before checking dominance. Remap every surviving
    /// dispatch decision and drop only decisions at removed sites.
    pub fn replace_cut_body(&mut self, f: crate::Func, body: Body) -> Result<(), String> {
        let (body, ids) = body.compact()?;
        let mut fun = self
            .functions
            .get(f.index())
            .ok_or("missing function to compact")?
            .clone();
        if fun.body.is_generator() != body.is_generator() {
            return Err("a body rewrite cannot change its execution kind".into());
        }
        fun.body = body.into();
        verify_function(self, &fun)?;
        let mut versions = self.versions.clone();
        versions.remap_caller(f, &ids);
        versions.check_caller(self, f, &fun.body)?;
        self.0.functions[f.index()] = fun;
        self.0.versions = versions;
        Ok(())
    }
    /// A body rewrite may not invalidate an existing dispatch decision.
    /// Definitions, signature and declaration-owned defaults stay intact.
    pub fn replace_body(&mut self, f: crate::Func, body: Body) -> Result<(), String> {
        let mut fun = self
            .functions
            .get(f.index())
            .ok_or("missing function to replace")?
            .clone();
        if fun.body.is_generator() != body.is_generator() {
            return Err("a body rewrite cannot change its execution kind".into());
        }
        fun.body = body.into();
        verify_function(self, &fun)?;
        self.versions.check_caller(self, f, &fun.body)?;
        self.0.functions[f.index()] = fun;
        Ok(())
    }
}
