use imre_analysis::{Call, Input, Member, Place, literal_word};
use imre_ir::*;
use imre_layout::*;
use std::fmt::Write;

mod abi;
mod action;
mod catalog;
mod collect;
mod collections;
mod convert;
mod cursor;
mod file;
mod function;
mod generator;
mod mapping;
pub use mapping::function_map;
mod math;
mod native;
mod numeric;
mod order;
mod properties;
mod reflection;
mod regions;
mod render;
mod reuse;
mod schema;
mod sequence;
mod slicing;
mod span;
mod text;
mod unwind;

/// The backend consumes one immutable plan. Clang sees a serialization of
/// the physical program, including only the selected support modules.
pub struct Translation {
    pub c: String,
    pub unwind: bool,
    pub libraries: Vec<&'static str>,
    /// Present only for an explicit source-map request.
    pub source_map: Option<String>,
}

type ResultC<T> = Result<T, String>;

struct Emit<'a> {
    p: &'a Plan<'a>,
    f: Func,
}

/// Already evaluated value, or a side-effect-free view into one.
/// Expanding a conversion must never re-execute a call or an allocation.
#[derive(Clone)]
struct View {
    ty: Ty,
    code: String,
}

impl View {
    fn new(ty: Ty, code: impl Into<String>) -> Self {
        Self {
            ty,
            code: code.into(),
        }
    }
}

/// The element ABI is distinct from the logical result of indexing.
/// Only lists use these compressed representations.
fn element_type(item: Ty, extent: Extent) -> String {
    use WordStorage::*;
    match extent {
        Extent::Narrow(w) => match w {
            U8 => "uint8_t",
            I8 => "int8_t",
            U16 => "uint16_t",
            I16 => "int16_t",
            U32 => "uint32_t",
            I32 => "int32_t",
        }
        .to_owned(),
        _ => t(item),
    }
}

fn t(ty: Ty) -> String {
    format!("t{}", ty.index())
}
fn local(v: Value) -> String {
    format!("v{}", v.index())
}
fn name(f: Func) -> String {
    format!("im_fn_{}", f.index())
}
fn slot(key: Place) -> String {
    match key {
        Place::Global(file, n) => format!("g{}_{}", file.index(), n.index()),
        Place::ClassMember(c, n) => format!("c{}_{}", c.index(), n.index()),
        Place::Registered(n) => format!("m{}", n.index()),
        Place::Field(_, n) => format!("f{}", n.index()),
        Place::FunctionField(f, n) => format!("attr{}_{}", f.index(), n.index()),
        Place::Capture(_, n) => format!("capture_{}", n.index()),
        Place::Default(f, n) => format!("d{}_{}", f.index(), n.index()),
        _ => unreachable!("not a standalone slot"),
    }
}

/// Octal escapes carry exactly one byte and cannot absorb adjacent digits.
/// This is also used for diagnostics, which can contain user identifiers.
fn quoted(text: &str) -> String {
    quoted_bytes(text.as_bytes())
}
fn quoted_bytes(bytes: &[u8]) -> String {
    let mut s = String::from("\"");
    for &b in bytes {
        match b {
            b' '..=b'~' if !matches!(b, b'"' | b'\\' | b'?') => s.push(char::from(b)),
            _ => write!(s, "\\{b:03o}").unwrap(),
        }
    }
    s.push('"');
    s
}

fn functions<'a>(p: &'a Plan<'_>) -> impl Iterator<Item = Func> + 'a {
    p.bodies
        .iter()
        .enumerate()
        .filter_map(|(index, b)| b.as_ref().map(|_| Func::at(index)))
}

pub fn generate(p: &Plan<'_>) -> Result<Translation, Problem> {
    translate(p, None)
}

pub fn generate_mapped(p: &Plan<'_>) -> Result<Translation, Problem> {
    translate(p, Some(Vec::new()))
}

fn translate(
    p: &Plan<'_>,
    mut origins: Option<Vec<mapping::Origin>>,
) -> Result<Translation, Problem> {
    let modules = abi::Modules::select(p);
    let mut out = String::new();
    writeln!(out, "/* {} */", p.analysis.policy.fingerprint()).unwrap();
    unwind::declare(p, &mut out);
    let libraries = modules.headers(&mut out);
    modules
        .declare(p, &mut out)
        .map_err(|s| Problem::new(p.program.function(Program::ENTRY).file, Span::default(), s))?;
    order::declare(p, &mut out)?;
    regions::declare(p, &mut out);
    for (&f, g) in &p.generators {
        let sig = Emit { p, f }
            .resume_signature(g)
            .map_err(|s| Problem::new(p.program.function(f).file, Span::default(), s))?;
        writeln!(out, "{sig};").unwrap();
    }
    for f in functions(p) {
        writeln!(out, "{};", Emit { p, f }.signature()).unwrap();
    }
    Emit {
        p,
        f: Program::ENTRY,
    }
    .cursor_helpers(&mut out)
    .map_err(|s| Problem::new(p.program.function(Program::ENTRY).file, Span::default(), s))?;
    // An import is an ordered call. Enter the initializing state before
    // running the body so cycles see only bindings already written. Publish
    // a child on the package exactly once after a successful return.
    for m in p.program.modules.values() {
        if m.init == Program::ENTRY || p.bodies[m.init.index()].is_none() {
            continue;
        }
        let i = m.file.index();
        let (param, arg) = if p.analysis.frame(m.init).observes_handler() {
            ("const im_error *handled", "handled")
        } else {
            ("void", "")
        };
        writeln!(out,"static uint8_t im_state_{i};\nstatic void im_import_{i}({param}) {{\n if (im_state_{i}) return;\n im_state_{i}=1;").unwrap();
        if modules.handlers {
            writeln!(
                out,
                " try {{ {}({arg}); }} catch(const im_error&) {{ im_state_{i}=0; throw; }}",
                name(m.init)
            )
            .unwrap();
        } else {
            writeln!(out, " {}({arg});", name(m.init)).unwrap();
        }
        writeln!(out, " im_state_{i}=2;").unwrap();
        if let Some((parent, leaf)) = m.parent {
            let s = slot(Place::Global(parent, leaf));
            writeln!(out, " {s}=0; has_{s}=true;").unwrap();
        }
        out.push_str("}\n");
    }
    for f in functions(p) {
        Emit { p, f }.function(&mut out, &mut origins)?;
    }
    out.push_str("\nint main(int argc, char **argv) {\n im_argc=argc; im_argv=argv;\n");
    if modules.heap {
        out.push_str(" GC_init();\n");
    }
    if modules.wide {
        out.push_str(" integer_init();\n");
    }
    let arg = if p.analysis.frame(Program::ENTRY).observes_handler() {
        "NULL"
    } else {
        ""
    };
    if modules.handlers {
        writeln!(
            out,
            " try {{ {}({arg}); }} catch (const im_error& ex) {{ uncaught(ex); }}",
            name(Program::ENTRY)
        )
        .unwrap();
    } else {
        writeln!(out, " {}({arg});", name(Program::ENTRY)).unwrap();
    }
    out.push_str(" return 0;\n}\n");
    let source_map = origins.map(|rows| mapping::render(p, &out, rows));
    Ok(Translation {
        c: out,
        unwind: modules.handlers,
        libraries,
        source_map,
    })
}

impl<'a> Emit<'a> {
    fn code(&self) -> &'a Body {
        &self.p.program.function(self.f).body
    }
    fn plan(&self) -> &'a BodyPlan {
        self.p.body(self.f)
    }
    fn layout(&self, ty: Ty) -> &'a Layout {
        self.p.types.get(ty)
    }
    fn view(&self, v: Value) -> View {
        View::new(self.plan().ty(v), local(v))
    }
    fn signature(&self) -> String {
        let params = self.code().params(Body::ENTRY);
        let mut args = Vec::new();
        if let Some(c) = self.p.region_for(self.f) {
            args.push(format!("struct im_region_{} *area", c.index()));
        }
        if !self.code().is_generator() && self.p.analysis.frame(self.f).observes_handler() {
            args.push("const im_error *handled".to_string());
        }
        if self.p.result_buffer(self.f).is_some() {
            args.push(format!("{} result_space", t(self.plan().result)));
        }
        if let Some(env) = self.p.environment(self.f) {
            args.push(format!("{} env", t(env)));
        }
        args.extend(
            params
                .iter()
                .map(|&v| format!("{} {}", t(self.plan().ty(v)), local(v))),
        );
        if args.is_empty() {
            args.push("void".into())
        }
        let args = args.join(", ");
        format!("static {} {}({args})", t(self.plan().result), name(self.f))
    }

    fn function(
        &self,
        out: &mut String,
        origins: &mut Option<Vec<mapping::Origin>>,
    ) -> Result<(), Problem> {
        let body = self.code();
        let frame = self.p.analysis.frame(self.f);
        writeln!(out, "\n{} {{", self.signature()).unwrap();
        let generator = self.p.generators.get(&self.f);
        let entry_error = |s| {
            Problem::new(
                self.p.program.function(self.f).file,
                body.end_span(Body::ENTRY),
                s,
            )
        };
        if let Some(g) = generator {
            self.start_generator(g, out).map_err(entry_error)?;
        }
        if generator.is_some()
            || self
                .plan()
                .values
                .iter()
                .flatten()
                .any(|i| matches!(i.action, Action::Exception))
        {
            out.push_str(" im_error pending;\n");
        }
        self.own_regions(out);
        self.own_results(out);
        for space in self
            .p
            .buffers
            .values()
            .filter(|b| b.owner.function == self.f)
        {
            let v = space.owner.value;
            let ty = self.plan().ty(v);
            let Layout::List(item, extent) = self.layout(ty) else {
                return Err(self.p.program.at(self.f, v, "invalid list buffer owner"));
            };
            let id = t(ty);
            let name = local(v);
            if matches!(extent, Extent::Inline(_)) {
                writeln!(out, " struct obj_{id} room_{name};").unwrap();
                continue;
            }
            let n = space.capacity;
            writeln!(
                out,
                " {} buf_{name}[{n}]; struct obj_{id} room_{name}={{0,{n},buf_{name}}};",
                element_type(*item, *extent)
            )
            .unwrap();
        }
        for b in body.blocks().filter(|&b| frame.live(b)) {
            let params = if b == Body::ENTRY && generator.is_none() {
                &[][..]
            } else {
                body.params(b)
            };
            for &v in params.iter().chain(body.ops(b)) {
                let inst = self.plan().inst(v);
                if inst.allocation == Allocation::Frame {
                    let object = match self.layout(inst.ty) {
                        Layout::Record(class) => format!("record{}", class.index()),
                        Layout::Iterator { .. } => format!("obj_{}", t(inst.ty)),
                        _ => return Err(self.p.program.at(self.f, v, "invalid frame allocation")),
                    };
                    writeln!(out, " struct {object} stack_{};", local(v)).unwrap();
                }
                writeln!(out, " {} {};", t(inst.ty), local(v)).unwrap();
            }
        }
        if generator.is_some() {
            self.resume_switch(out).map_err(entry_error)?;
        }
        for b in body.blocks().filter(|&b| frame.live(b)) {
            writeln!(out, "b{}: {{", b.index()).unwrap();
            for &v in body.ops(b) {
                let inst = self.plan().inst(v);
                let start = out.len();
                let catch = match body.inst(v).unwind {
                    Unwind::Handler(e) if frame.taken(e) => Some(e),
                    _ => None,
                };
                if catch.is_some() {
                    out.push_str(" try {\n");
                }
                let ambient = frame.resumes.get(&v).is_some_and(|targets| {
                    targets
                        .iter()
                        .any(|&f| self.p.analysis.frame(f).observes_handler())
                });
                if ambient {
                    writeln!(
                        out,
                        " {{ const im_error *im_iter_handled={};",
                        self.handled(v)
                    )
                    .unwrap();
                }
                self.action(v, inst, out).map_err(|s| {
                    self.p
                        .program
                        .at(self.f, v, format!("{s} ({:?})", inst.action))
                })?;
                if ambient {
                    out.push_str(" }\n");
                }
                if let Some(e) = catch {
                    out.push_str(" } catch (const im_error& ex) { pending=ex;\n");
                    self.edge(e, out)
                        .map_err(|s| self.p.program.at(self.f, v, s))?;
                    out.push_str(" }\n");
                }
                if let Some(rows) = origins
                    && out.len() != start
                {
                    rows.push(mapping::Origin {
                        bytes: start..out.len(),
                        f: self.f,
                        b,
                        value: Some(v),
                    });
                }
            }
            let start = out.len();
            self.end(b, body.term(b), out).map_err(|s| {
                Problem::new(self.p.program.function(self.f).file, body.end_span(b), s)
            })?;
            if let Some(rows) = origins
                && out.len() != start
            {
                rows.push(mapping::Origin {
                    bytes: start..out.len(),
                    f: self.f,
                    b,
                    value: None,
                });
            }
            out.push_str("}\n");
        }
        if generator.is_some() {
            self.finish_generator(out).map_err(entry_error)?;
        }
        out.push_str("}\n");
        Ok(())
    }

    fn end(&self, b: BlockId, term: Term, out: &mut String) -> ResultC<()> {
        let frame = self.p.analysis.frame(self.f);
        match term {
            Term::Jump(edge) => self.edge(edge, out)?,
            Term::Branch { condition, yes, no } => match (frame.taken(yes), frame.taken(no)) {
                (true, true) if self.p.update_edge(self.f, yes) => self.edge(yes, out)?,
                (true, true) if self.p.update_edge(self.f, no) => self.edge(no, out)?,
                (true, true) => {
                    writeln!(out, " if ({}) {{", self.truth(&self.view(condition))?).unwrap();
                    self.edge(yes, out)?;
                    out.push_str(" } else {\n");
                    self.edge(no, out)?;
                    out.push_str(" }\n");
                }
                (true, false) => self.edge(yes, out)?,
                (false, true) => self.edge(no, out)?,
                _ => return Err("reachable branch with no live successors".into()),
            },
            Term::Return(v) if self.code().is_generator() => {
                let g = &self.p.generators[&self.f];
                let value = self.convert(&self.view(v), g.completion)?;
                writeln!(
                    out,
                    " if (completed) {{ completed->value={value}; completed->returned=true; }} x->state=UINT32_MAX; return result;"
                )
                .unwrap();
            }
            Term::Return(v) => writeln!(
                out,
                " return {};",
                self.convert(&self.view(v), self.plan().result)?
            )
            .unwrap(),
            Term::Raise { value, handler } => {
                let ex = self.as_error(&self.view(value))?;
                if let Some(edge) = handler {
                    writeln!(out, " pending={ex};").unwrap();
                    self.edge(edge, out)?;
                } else {
                    writeln!(out, " raise_error({ex});").unwrap();
                }
            }
            Term::Yield { value, .. } => self.suspend(b, value, out)?,
        }
        Ok(())
    }

    fn edge(&self, e: EdgeId, out: &mut String) -> ResultC<()> {
        let body = self.code();
        let target = body.target(e);
        let params = body.params(target);
        // SSA edge assignments are simultaneous, including rotations around
        // a back edge. Keep all source values intact until conversions finish.
        for (i, (&v, &arg)) in params.iter().zip(body.inputs(e)).enumerate() {
            let ty = self.plan().ty(v);
            writeln!(
                out,
                " {} edge_{i} = {};",
                t(ty),
                self.convert(&self.view(arg), ty)?
            )
            .unwrap();
        }
        for (i, &v) in params.iter().enumerate() {
            writeln!(out, " {} = edge_{i};", local(v)).unwrap();
        }
        writeln!(out, " goto b{};", target.index()).unwrap();
        Ok(())
    }
}
