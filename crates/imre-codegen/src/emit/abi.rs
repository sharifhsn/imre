use super::*;

/// Dependencies of this program, determined after layout. In particular
/// word-only code does not need declarations, startup or linkage for GMP.
pub(super) struct Modules {
    pub(super) handlers: bool,
    capture_stop: bool,
    render: bool,
    retain_frames: bool,
    caught_literals: bool,
    parse_float: bool,
    math: bool,
    lgamma: bool,
    pub(super) heap: bool,
    pub(super) wide: bool,
    random: bool,
    syntax: bool,
    files: bool,
    complex: bool,
    strings: bool,
    writer: bool,
    repr: bool,
    quote_bytes: bool,
    pack: bool,
    slices: bool,
    spans: bool,
    strided_text: bool,
    list_mutation: bool,
}

impl Modules {
    pub(super) fn select(p: &Plan<'_>) -> Self {
        use Layout::*;
        // Explicit raises to a lexical handler lower to ordinary edges.
        // Only a potentially throwing instruction needs native unwinding.
        let handlers = !p.generators.is_empty()
            || p.types.rows().any(|(_,layout)|{
                matches!(layout,Iterator{source:Traversal::Map{apply,..},..} if p.analysis.frame(*apply).can_raise_stop())
            })
            || functions(p).any(|f| {
                let body = &p.program.function(f).body;
                let frame = p.analysis.frame(f);
                body.blocks().filter(|&b| frame.live(b)).any(|b| {
                    body.ops(b).iter().any(
                        |&v| matches!(body.inst(v).unwind,Unwind::Handler(e) if frame.taken(e)),
                    )
                })
            });
        let mut caught_literals = false;
        let (mut parse_float, mut math, mut lgamma) = (false, false, false);
        let mut heap = !p.generators.is_empty()
            || p.bodies
                .iter()
                .flatten()
                .flat_map(|b| b.values.iter().flatten())
                .flat_map(Inst::leaves)
                .any(|i| i.allocation == Allocation::Managed);
        let mut wide = p.uses(Ty::INTEGER)
            || p.generators
                .values()
                .any(|g| [g.item, g.sent, g.completion].contains(&Ty::INTEGER));
        for (_, layout) in p.types.rows() {
            heap |= matches!(layout, List(..) | Set(_) | Dict(..));
            wide |= match layout {
                Variant(tags) => tags.iter().any(|(_, ty)| *ty == Ty::INTEGER),
                Tuple(ts) | Slice(ts) => ts.contains(&Ty::INTEGER),
                Frozen(t) | Cell(t) | List(t, _) | Set(t) | Range(t) | Iterator { item: t, .. } => {
                    *t == Ty::INTEGER
                }
                Step { item, completion } => *item == Ty::INTEGER || *completion == Ty::INTEGER,
                Dict(k, v, _) => *k == Ty::INTEGER || *v == Ty::INTEGER,
                _ => false,
            };
        }
        let syntax = p
            .types
            .rows()
            .any(|(_, layout)| matches!(layout, Layout::Handle(_)));
        let random = p
            .bodies
            .iter()
            .flatten()
            .flat_map(|b| b.values.iter().flatten())
            .flat_map(Inst::leaves)
            .any(|i| {
                matches!(
                    i.action,
                    Action::Native(Builtin::Seed | Builtin::Random | Builtin::RandRange)
                )
            });
        let mut spans = false;
        let mut strings = false;
        let mut writer = false;
        let mut repr = false;
        let mut quote_bytes = false;
        let mut pack = false;
        let mut slices = false;
        let mut strided_text = false;
        let mut list_mutation = false;
        let mut render = false;
        for f in functions(p) {
            let body = &p.program.function(f).body;
            let plan = p.body(f);
            for (index, inst) in plan
                .values
                .iter()
                .enumerate()
                .filter_map(|(i, v)| Some((i, v.as_ref()?)))
            {
                let inputs = |ty| {
                    body.args(Value::at(index)).iter().any(|&v| {
                    let val=plan.ty(v);
                    val == ty || matches!(p.types.get(val),Layout::Variant(arms) if arms.iter().any(|&(_,t)| t==ty))
                })
                };
                for i in inst.leaves() {
                    if matches!(
                        i.action,
                        Action::Output
                            | Action::Format(_)
                            | Action::Native(
                                Builtin::Print | Builtin::Str | Builtin::Repr | Builtin::Ascii
                            )
                            | Action::MakeError(_)
                    ) {
                        for &v in body.args(Value::at(index)) {
                            sequence_format(
                                &p.types,
                                plan.ty(v),
                                false,
                                &mut strings,
                                &mut repr,
                                &mut quote_bytes,
                                &mut writer,
                            );
                        }
                    }
                    match i.action {
                        Action::Render(_) => {
                            render = true;
                            heap = true;
                        }
                        Action::Native(Builtin::Int | Builtin::Float) => {
                            let literal = inputs(Ty::TEXT) || inputs(Ty::BYTES);
                            caught_literals |= handlers && literal;
                            parse_float |=
                                literal && matches!(i.action, Action::Native(Builtin::Float));
                        }
                        Action::Native(Builtin::Math(op)) => {
                            use imre_ir::native::Math::*;
                            lgamma |= op == Lgamma;
                            math |= matches!(
                                op,
                                Sin | Cos | Acos | Lgamma | Exp | Sqrt | Log | Log2 | Log10
                            );
                        }
                        Action::MakeError(k) => {
                            if p.analysis.hierarchy.exception_matches(
                                k,
                                imre_analysis::Kind::Native(Builtin::Error(ErrorClass::KeyError)),
                            ) && inputs(Ty::TEXT)
                            {
                                repr = true;
                                strings = true;
                            }
                            strings |= p
                                .types
                                .lookup(&Layout::Target(
                                    imre_analysis::Kind::ExceptionType,
                                    Ty::ERROR_TOKEN,
                                ))
                                .is_some_and(inputs)
                                || inputs(Ty::WORD)
                                || inputs(Ty::FLOAT)
                                || inputs(Ty::COMPLEX)
                                || inputs(Ty::INTEGER)
                                || inputs(Ty::BYTES);
                            quote_bytes |= inputs(Ty::BYTES);
                        }
                        Action::Native(Builtin::Bytes) => {
                            pack |= body
                                .args(Value::at(index))
                                .get(1)
                                .is_some_and(|&v| plan.ty(v) != Ty::BYTES);
                        }
                        Action::Unpack { exact: false, .. } => heap |= handlers,
                        Action::Section(ref section) => {
                            slices = true;
                            list_mutation |= matches!(
                                **section,
                                imre_analysis::Section::Replace | imre_analysis::Section::Delete
                            );
                            strided_text |= matches!(
                                **section,
                                imre_analysis::Section::Span { contiguous: false }
                            );
                        }
                        Action::Member(Member::Span(method)) => {
                            use imre_analysis::SpanOp::*;
                            match method.op {
                                StartsWith | EndsWith => slices = true,
                                Join => {
                                    spans = true;
                                    writer = true;
                                    strings = true;
                                }
                                _ => spans = true,
                            }
                        }
                        Action::Require(Contract::Text(Presentation::Ascii))
                        | Action::Format(Presentation::Ascii | Presentation::Repr)
                        | Action::Native(Builtin::Repr | Builtin::Ascii) => {
                            repr |= inputs(Ty::TEXT);
                            quote_bytes |= inputs(Ty::BYTES);
                            strings = true;
                        }
                        Action::Format(_) | Action::Native(Builtin::Str) => {
                            strings = true;
                            quote_bytes |= inputs(Ty::BYTES);
                        }
                        Action::Output | Action::Native(Builtin::Print) => {
                            quote_bytes |= inputs(Ty::BYTES)
                        }
                        Action::JoinSpan | Action::RepeatSpan => strings = true,
                        _ => {}
                    }
                }
            }
        }
        for f in &p.analysis.raised_completions {
            let completion = p.generators[f].completion;
            if completion != Ty::NONE {
                strings = true;
                quote_bytes |= completion == Ty::BYTES;
                sequence_format(
                    &p.types,
                    completion,
                    false,
                    &mut strings,
                    &mut repr,
                    &mut quote_bytes,
                    &mut writer,
                );
            }
        }
        let files = p.types.rows().any(|(_, layout)| {
            matches!(
                layout,
                Layout::Iterator {
                    source: Traversal::File(_),
                    ..
                }
            )
        });
        if files {
            strings = true;
            writer = true;
            slices = true;
            repr = true;
        }
        let capture_stop = p.stop_value.is_some();
        Self {
            capture_stop,
            render,
            retain_frames:p.generators.values().any(|g|g.owned_cursor.is_some()),
            handlers,
            caught_literals,
            parse_float, math, lgamma,
            strings,
            writer,
            slices,
            strided_text,
            list_mutation,
            repr,
            quote_bytes,
            spans,
            pack,
            syntax,
            files,
            complex:p.uses(Ty::COMPLEX)||p.types.rows().any(|(_,layout)|matches!(layout,Layout::Variant(arms) if arms.iter().any(|&(_,t)|t==Ty::COMPLEX))),
            heap: heap
                || syntax
                || capture_stop
                || caught_literals
                || (math && handlers)
                || wide
                || strings
                || strided_text
                || quote_bytes
                || pack,
            wide,
            random,
        }
    }

    pub(super) fn headers(&self, out: &mut String) -> Vec<&'static str> {
        let mut libraries = vec![];
        if self.handlers {
            out.push_str("#define IM_HANDLERS 1\n");
            libraries.push("-lstdc++");
        }
        if self.caught_literals {
            out.push_str("#define IM_CAUGHT_LITERALS 1\n");
        }
        if self.retain_frames {
            out.push_str("#define IM_FRAME_RELEASE 1\n");
        }
        if self.capture_stop {
            out.push_str("#define IM_CAPTURE_STOP 1\n");
        }
        if self.heap {
            out.push_str("#define IM_MANAGED 1\n");
        }
        out.push_str(include_str!("../../runtime/core.h"));
        if self.complex {
            out.push_str(include_str!("../../runtime/complex.h"));
        }
        if self.heap {
            out.push_str(include_str!("../../runtime/memory.h"));
            libraries.push("-l:libgc.so.1");
        }
        if self.syntax || self.files {
            out.push_str(include_str!("../../runtime/resource.h"));
        }
        if self.syntax {
            out.push_str(include_str!("../../runtime/syntax.h"));
            libraries.extend(["-l:libimre_syntax.a", "-ldl", "-lpthread"]);
        }
        if self.wide {
            out.push_str(include_str!("../../runtime/integer.h"));
            libraries.push("-lgmp");
        }
        if self.syntax {
            out.push_str(include_str!("../../runtime/syntax_fields.h"));
        }
        if self.math {
            out.push_str(include_str!("../../runtime/math.h"));
        }
        if self.lgamma {
            out.push_str(include_str!("../../runtime/lgamma.h"));
        }
        if self.parse_float || self.spans {
            out.push_str(include_str!("../../runtime/decimal.h"));
        }
        if self.spans {
            out.push_str(include_str!("../../runtime/span.h"));
        }
        if self.parse_float {
            out.push_str(include_str!("../../runtime/parse_float.h"));
        }
        if self.slices {
            out.push_str(include_str!("../../runtime/slice.h"));
        }
        if self.list_mutation {
            out.push_str(include_str!("../../runtime/list_section.h"));
        }
        if self.strided_text {
            out.push_str(include_str!("../../runtime/text_stride.h"));
        }
        if self.strings {
            out.push_str(include_str!("../../runtime/text.h"));
        }
        if self.render {
            out.push_str(include_str!("../../runtime/render.h"));
        }
        if self.writer {
            out.push_str(include_str!("../../runtime/text_writer.h"));
        }
        if self.pack {
            out.push_str(include_str!("../../runtime/bytes_pack.h"));
        }
        if self.quote_bytes {
            out.push_str(include_str!("../../runtime/bytes_repr.h"));
        }
        if self.repr {
            out.push_str(include_str!("../../runtime/printable.h"));
            out.push_str(include_str!("../../runtime/repr.h"));
        }
        if self.files {
            out.push_str(include_str!("../../runtime/file.h"));
        }
        if self.random {
            out.push_str(include_str!("../../runtime/random.h"));
        }
        libraries.push("-lm");
        libraries
    }

    pub(super) fn declare(&self, p: &Plan<'_>, out: &mut String) -> ResultC<()> {
        use Layout::*;
        // The type interner inserts value dependencies in postorder.
        // Recursive records and aggregates refer to allocated storage by
        // pointer, so they do not need a complete definition at this point.
        for (ty, layout) in p.types.rows() {
            let id = t(ty);
            let def = match layout {
                None | Erased | Unbound | Argv => "uint8_t".into(),
                Frozen(payload) | Target(_, payload) => t(*payload),
                DictView {
                    table,
                    identity: false,
                    ..
                } => t(*table),
                DictView { identity: true, .. } => format!("struct obj_{id} *"),
                Word => "word".into(),
                Integer if !self.wide => continue,
                Integer => "integer".into(),
                Float => "double".into(),
                Complex if !self.complex => continue,
                Complex => "im_complex".into(),
                Text | Bytes => "text".into(),
                Handle(imre_ir::native::Handle::Names) => {
                    super::schema::names(p, out);
                    "im_names".into()
                }
                Handle(_) => "im_syntax".into(),
                Bool => "bool".into(),
                Exception => "im_error".into(),
                ErrorToken => "const im_error_class *".into(),
                Environment(_) | Cell(_) => format!("struct obj_{id} *"),
                Bound { receiver, env } => {
                    format!("struct {{ {} receiver; {} env; }}", t(*receiver), t(*env))
                }
                Record(class) | Nullable(class) => format!("struct record{} *", class.index()),
                Tuple(parts) | Slice(parts) => {
                    let mut fields = String::new();
                    for (i, &part) in parts.iter().enumerate() {
                        write!(fields, " {} a{i};", t(part)).unwrap();
                    }
                    if parts.is_empty() {
                        fields.push_str(" uint8_t empty;");
                    }
                    format!("struct {{{fields} }}")
                }
                Range(item) => format!("struct {{ {} start, stop, step; }}", t(*item)),
                Iterator { .. } | List(..) | Set(_) | Dict(..) => format!("struct obj_{id} *"),
                Step {
                    item,
                    completion: Ty::NONE,
                } => format!("struct {{ bool ready; {} item; }}", t(*item)),
                Step { item, completion } => format!(
                    "struct {{ bool ready; union {{ {} item; {} done; }}; }}",
                    t(*item),
                    t(*completion)
                ),
                Variant(tags) => {
                    let mut payload = String::new();
                    for (i, &(_, part)) in tags.iter().enumerate() {
                        if !p.types.payload(part).empty() {
                            write!(payload, " {} a{i};", t(part)).unwrap();
                        }
                    }
                    if payload.is_empty() {
                        "struct { uint8_t tag; }".into()
                    } else {
                        format!("struct {{ uint8_t tag; union {{{payload} }}; }}")
                    }
                }
            };
            writeln!(out, "typedef {def} {id};").unwrap();
        }
        for (ty, layout) in p.types.rows() {
            let id = t(ty);
            match layout {
                Record(class) => {
                    writeln!(out, "struct record{} {{", class.index()).unwrap();
                    let mut empty = true;
                    let mut flags = String::new();
                    for (&key, &storage) in &p.slots {
                        if matches!(key,Place::Field(c,_) if c==*class) {
                            writeln!(out, " {} {};", t(storage), slot(key)).unwrap();
                            empty = false;
                            if p.needs_flag(key) {
                                writeln!(flags, " bool has_{};", slot(key)).unwrap();
                            }
                        }
                    }
                    if empty {
                        flags.push_str(" uint8_t empty;\n");
                    }
                    out.push_str(&flags);
                    out.push_str("};\n");
                }
                Cell(item) => writeln!(
                    out,
                    "struct obj_{id} {{ {} value; bool ready; }};",
                    t(*item)
                )
                .unwrap(),
                Environment(f) => {
                    let def = p.program.function(*f);
                    let fields = def
                        .defaults
                        .iter()
                        .map(|&n| Place::Default(*f, n))
                        .chain(def.captures.iter().map(|&n| Place::Capture(*f, n)));
                    writeln!(out, "struct obj_{id} {{").unwrap();
                    for field in fields {
                        writeln!(out, " {} {};", t(p.slot(field)), slot(field)).unwrap();
                    }
                    let first = Place::FunctionField(*f, Symbol::new(0));
                    let last = Place::FunctionField(*f, Symbol::new(u32::MAX));
                    let mut attrs = p.slots.range(first..=last).peekable();
                    if def.defaults.is_empty() && def.captures.is_empty() && attrs.peek().is_none()
                    {
                        out.push_str(" uint8_t identity;\n");
                    }
                    for (&key, &ty) in attrs {
                        let name = slot(key);
                        writeln!(out, " {} {name}; bool has_{name};", t(ty)).unwrap();
                    }
                    out.push_str("};\n");
                }
                DictView {
                    identity: true,
                    table,
                    ..
                } => writeln!(out, "struct obj_{id} {{ {} table; }};", t(*table)).unwrap(),
                Iterator {
                    source: Traversal::Parts(_),
                    ..
                } => writeln!(out, "struct obj_{id} {{ span_parts parts; }};").unwrap(),
                Iterator {
                    source: Traversal::File(_),
                    ..
                } => writeln!(out, "struct obj_{id} {{ im_file file; }};").unwrap(),
                Iterator {
                    source: Traversal::Generator(f),
                    ..
                } => generator::frame(p, *f, &id, out),
                Iterator { source, class, .. } => {
                    writeln!(out, "struct obj_{id} {{").unwrap();
                    if *class == Some(imre_analysis::ClassShape::Range) {
                        out.push_str(" bool short_range;\n");
                    }
                    for (i, &input) in source.inputs().iter().enumerate() {
                        writeln!(out, " {} source{i};", t(input)).unwrap();
                        if !matches!(p.types.get(input), Iterator { .. }) {
                            writeln!(out, " word index{i};").unwrap();
                        }
                        if p.types.get(input).iterator_checks_size() {
                            writeln!(out, " word size{i};").unwrap();
                        }
                    }
                    if let Traversal::Map {
                        apply,
                        callback,
                        strict,
                        ..
                    } = source
                    {
                        if let Some(cache) = p.reuse.get(&ReuseSite::Cursor(*apply)) {
                            writeln!(out, " {} previous;", reuse::storage(cache)).unwrap();
                        }
                        if !p.types.payload(*callback).empty() {
                            writeln!(out, " {} callback;", t(*callback)).unwrap();
                        }
                        if strict.is_none() {
                            writeln!(out, " bool strict;").unwrap();
                        }
                    }
                    if let Traversal::Enumerate { counter, .. } = source {
                        writeln!(out, " {} count;", t(*counter)).unwrap();
                    }
                    if source.inputs().is_empty() {
                        out.push_str(" uint8_t empty;\n");
                    }
                    out.push_str("};\n");
                }
                List(item, Extent::Inline(n)) => {
                    let element = t(*item);
                    writeln!(out, "struct obj_{id} {{ {element} data[{n}]; }};").unwrap();
                }
                List(item, extent) => list(
                    out,
                    &id,
                    &element_type(*item, *extent),
                    pointer_free(&p.types, *item),
                ),
                layout @ (Set(_) | Dict(..)) => table(out, &id, layout)?,
                _ => (),
            }
        }
        for (id, info) in p.analysis.properties.iter() {
            if info.unique && info.tracks_name() {
                writeln!(out, "static word property_label_{};", id.index()).unwrap();
            }
        }
        if let Some(ty) = p.stop_value {
            let id = t(ty);
            let absent = Emit {
                p,
                f: Program::ENTRY,
            }
            .convert(&View::new(Ty::NONE, "0"), ty)?;
            writeln!(
                out,
                r#"struct im_stop {{ {id} value; }};
static inline im_error im_stop_error(im_error e, {id} value) {{
    e.payload=(struct im_stop*)heap(sizeof(*e.payload));
    e.payload->value=value;
    return e;
}}
static inline {id} im_stop_value(im_error e) {{
    if (!e.kind->stop) {{
        size_t n=strlen(e.kind->name)+64;
        char *msg=(char*)heap(n);
        snprintf(msg,n,"'%s' object has no attribute 'value'",e.kind->name);
        fail(&IM_AttributeError,msg);
    }}
    return e.payload?e.payload->value:({absent});
}}"#
            )
            .unwrap();
        }
        for (&key, &ty) in &p.slots {
            if !matches!(key, Place::Field(..) | Place::Capture(..))
                && !matches!(key,Place::Default(f,_)|Place::FunctionField(f,_) if p.environment(f).is_some())
            {
                let s = slot(key);
                writeln!(out, "static {} {s};", t(ty)).unwrap();
                if p.needs_flag(key) {
                    writeln!(out, "static bool has_{s};").unwrap();
                }
            }
        }
        Ok(())
    }
}

// Containers format their children using repr even for str and print.
// Walk the finite layout graph. Only dynamic lengths need a writer.
fn sequence_format(
    types: &Types,
    ty: Ty,
    nested: bool,
    strings: &mut bool,
    repr: &mut bool,
    bytes: &mut bool,
    writer: &mut bool,
) {
    match types.get(ty) {
        Layout::Variant(arms) => {
            for &(_, part) in arms {
                sequence_format(types, part, nested, strings, repr, bytes, writer);
            }
        }
        Layout::Handle(imre_ir::native::Handle::Names) => {
            *strings = true;
            *writer = true;
            *repr = true;
        }
        Layout::Tuple(fields) => {
            *strings = true;
            for &part in fields {
                sequence_format(types, part, true, strings, repr, bytes, writer);
            }
        }
        Layout::List(item, _) => {
            *strings = true;
            *writer = true;
            sequence_format(types, *item, true, strings, repr, bytes, writer);
        }
        Layout::Text if nested => *repr = true,
        Layout::Bytes if nested => *bytes = true,
        _ => {}
    }
}

pub(super) fn pointer_free(types: &Types, ty: Ty) -> bool {
    use Layout::*;
    match types.get(ty) {
        None
        | Erased
        | Bool
        | Word
        | Float
        | Complex
        | Unbound
        | Argv
        | Handle(imre_ir::native::Handle::Names) => true,
        Tuple(ts) | Slice(ts) => ts.iter().all(|&t| pointer_free(types, t)),
        Variant(tags) => tags.iter().all(|&(_, t)| pointer_free(types, t)),
        Frozen(t) | Target(_, t) | Range(t) => pointer_free(types, *t),
        Step { item, completion } => pointer_free(types, *item) && pointer_free(types, *completion),
        _ => false,
    }
}

fn list(out: &mut String, id: &str, item: &str, atomic: bool) {
    let alloc = if atomic { "atomic_heap" } else { "heap" };
    writeln!(
        out,
        r#"
struct obj_{id} {{ word n, capacity; {item} *data; }};
// The exact length is known and no alias resizes this allocation.
// The only pointer in a pointer-free row points back into this block.
static inline {id} packed_{id}(word n) {{
    const size_t a=__alignof__({item});
    const size_t head=(sizeof(struct obj_{id}) + a-1) & ~(a-1);
    size_t bytes=bytes_for(n,sizeof({item}));
    if (bytes>PTRDIFF_MAX-head) fail(&IM_MemoryError,"list is too large");
    unsigned char *base=(unsigned char*){alloc}(head+bytes);
    {id} r=({id})base;
    r->n=0; r->capacity=-1;
    r->data=n ? ({item}*)(base+head) : NULL;
    return r;
}}
static inline {id} new_{id}(word reserve) {{
    {id} r=({id})heap(sizeof(*r));
    if (reserve) {{
        r->data=({item}*){alloc}(bytes_for(reserve,sizeof(*r->data)));
        r->capacity=reserve;
    }}
    return r;
}}
static inline void reserve_{id}({id} r, word n) {{
    if (n<=r->capacity) return;
    if (r->capacity<0) fail(&IM_RuntimeError,"invalid resize of fixed storage");
    word cap=r->capacity<4 ? 4 : r->capacity;
    if (cap<=(INT64_MAX/2) && cap<n) cap*=2;
    if (cap<n) cap=n;
    size_t bytes=bytes_for(cap,sizeof(*r->data));
    r->data=({item}*)(r->data ? resize(r->data,bytes) : {alloc}(bytes));
    r->capacity=cap;
}}
static inline void append_{id}({id} r,{item} item) {{
    if (r->n==INT64_MAX) fail(&IM_MemoryError,"list is too large");
    reserve_{id}(r,r->n+1);
    r->data[r->n++]=item;
}}
static inline {item} pop_{id}({id} r,word i) {{
    if (!r->n) fail(&IM_IndexError,"pop from empty list");
    i=checked_index(i,r->n);
    {item} result=r->data[i];
    --r->n;
    if (i<r->n) memmove(r->data+i,r->data+i+1,(size_t)(r->n-i)*sizeof(*r->data));
    r->data[r->n]=({item}){{0}};
    return result;
}}"#
    )
    .unwrap();
}

/// Open addressing for integer and immutable span keys. The key domain
/// always includes zero and every other bit pattern of a signed word.
fn table(out: &mut String, id: &str, layout: &Layout) -> ResultC<()> {
    let (key, item, occupancy) = layout.table().ok_or("expected table")?;
    // A zero in a packed bucket marks an empty bucket. The real zero
    // has one separate membership bit. It never needs probing or moving.
    let packed = occupancy == Occupancy::ZeroWithSideBit;
    let ordered = occupancy == Occupancy::Index;
    let (meta, flag, slot, open) = match occupancy {
        Occupancy::Flag => (
            "",
            "bool used;",
            "r->entries[i].used ? i : -1",
            "r->entries[i].used=true;",
        ),
        Occupancy::ZeroWithSideBit => ("bool has_zero;", "", "r->entries[i].key ? i : -1", ""),
        Occupancy::Index => (
            "word *indices;",
            "",
            "r->indices[i]-1",
            "r->indices[i]=r->n+1; i=r->n;",
        ),
    };
    let (special_find, special_add, special_clear) = if packed {
        (
            "if (!key) return r->has_zero ? r->cap : -1; if (!r->cap) return -1;",
            "if (!key) { if (!r->has_zero) { r->has_zero=true; ++r->n; } return; }",
            "r->has_zero=false;",
        )
    } else if ordered {
        (
            "if (!r->n) return -1;",
            "",
            "if (r->n) memset(r->indices,0,(size_t)r->cap*sizeof(*r->indices));",
        )
    } else {
        ("if (!r->n) return -1;", "", "")
    };
    if !key.integer() && !key.span() && key != Ty::ERASED {
        return Err("unsupported table key layout".into());
    }
    let k = t(key);
    let (hash, eq) = if key.span() {
        ("text_hash(key)", "text_cmp(e->key,key)==0")
    } else if key == Ty::INTEGER {
        ("int_hash(key)", "int_equal(e->key,key)")
    } else {
        ("key", "e->key==key")
    };
    let field = item.map_or_else(String::new, |v| format!("{} value;", t(v)));
    let input = item.map_or_else(String::new, |v| format!(", {} value", t(v)));
    let store = if item.is_some() {
        "r->entries[i].value=value;"
    } else {
        ""
    };
    let alloc = if key.small() && item.is_none() {
        "atomic_heap(bytes); memset(r->entries,0,bytes)"
    } else {
        "heap(bytes)"
    };
    let count = if ordered { "r->cap-r->cap/3" } else { "r->cap" };
    let live = if ordered { "r->n" } else { "r->cap" };
    // An ordered mapping keeps a dense prefix of entries. Only the
    // bucket-to-entry indices move during rehash. Replacements preserve
    // the position and the identity of the originally inserted key.
    let rehash = if ordered {
        format!(
            r#"
    size_t nbytes=bytes_for(r->cap,sizeof(*r->indices));
    r->indices=(word*)atomic_heap(nbytes);
    memset(r->indices,0,nbytes);
    if (r->n) memcpy(r->entries,entries,(size_t)r->n*sizeof(*entries));
    for (word j=0;j<r->n;j++) {{
        word i=locate_{id}(r,entries[j].key);
        r->indices[i]=j+1;
    }}"#
        )
    } else {
        let occupied = if packed { "key" } else { "used" };
        format!(
            r#"
    for (word j=0;j<old;j++) {{
        if (entries[j].{occupied}) {{
            word i=locate_{id}(r,entries[j].key);
            r->entries[i]=entries[j];
        }}
    }}"#
        )
    };
    writeln!(
        out,
        r#"
struct entry_{id} {{ {k} key; {field} {flag} }};
struct obj_{id} {{ word n, cap; struct entry_{id} *entries; {meta} }};
static inline {id} new_{id}(void) {{ return ({id})heap(sizeof(struct obj_{id})); }}
static inline word slot_{id}({id} r, word i) {{ return {slot}; }}
static inline word locate_{id}({id} r, {k} key) {{
    bits mask=(bits)r->cap-1;
    bits h=(bits){hash};
    h^=h>>33;
    h*=UINT64_C(0xff51afd7ed558ccd);
    h^=h>>33;
    for (bits i=h&mask;;i=(i+1)&mask) {{
        word j=slot_{id}(r,(word)i);
        if (j<0) return (word)i;
        struct entry_{id} *e=&r->entries[j];
        if ({eq}) return (word)i;
    }}
}}
static inline word find_{id}({id} r, {k} key) {{
    {special_find}
    word i=locate_{id}(r,key);
    return slot_{id}(r,i);
}}
static void grow_{id}({id} r) {{
    word old=r->cap;
    if (old>INT64_MAX/2) fail(&IM_MemoryError,"table too large");
    struct entry_{id} *entries=r->entries;
    r->cap=old ? old*2 : 8;
    size_t bytes=bytes_for({count},sizeof(*entries));
    r->entries=(struct entry_{id}*){alloc};
    {rehash}
}}
// Preserve the first probe on a hit or an insertion without growth.
// Only a real resize invalidates the bucket index.
static inline word place_{id}({id} r,{k} key,bool *added) {{
    if (!r->cap) grow_{id}(r);
    word i=locate_{id}(r,key);
    word found=slot_{id}(r,i);
    if (added) *added=found<0;
    if (found>=0) return found;
    if (r->n>=r->cap-r->cap/3) {{
        grow_{id}(r);
        i=locate_{id}(r,key);
    }}
    {open}
    r->entries[i].key=key;
    ++r->n;
    return i;
}}
static inline void insert_{id}({id} r,{k} key{input}) {{
    {special_add}
    word i=place_{id}(r,key,NULL);
    {store}
}}
static inline void clear_{id}({id} r) {{
    {special_clear}
    if (r->n && r->cap) memset(r->entries,0,(size_t)({live})*sizeof(*r->entries));
    r->n=0;
}}"#
    )
    .unwrap();
    if item.is_none() {
        let zero = if packed {
            "if (*pos==r->cap && r->has_zero) { ++*pos; *key=0; return true; }"
        } else {
            ""
        };
        writeln!(
            out,
            r#"static inline bool next_key_{id}({id} r,word *pos,{k} *key) {{
    while (*pos<r->cap) {{
        word i=(*pos)++;
        if (slot_{id}(r,i)>=0) {{ *key=r->entries[i].key; return true; }}
    }}
    {zero}
    return false;
}}"#
        )
        .unwrap();
    }
    Ok(())
}
