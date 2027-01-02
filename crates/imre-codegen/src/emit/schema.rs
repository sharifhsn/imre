//! Borrowed sequence projections on native handles. A name tuple owns
//! nothing and can escape the parser, including through a generator.
use super::*;
use imre_ir::{
    native::Handle,
    syntax::{Kind, Metadata},
};

pub(super) fn table(meta: Metadata) -> &'static str {
    match meta {
        Metadata::Fields => "im_fields",
        Metadata::Attributes => "im_attributes",
    }
}

pub(super) fn names(p: &Plan<'_>, out: &mut String) {
    out.push_str(
        r#"
typedef struct { const text *data; word n; } im_names;
static inline text im_name_at(im_names xs,word i) {
    if (i<0) i+=xs.n;
    if (i<0 || i>=xs.n) fail(&IM_IndexError,"tuple index out of range");
    return xs.data[i];
}
static inline bool im_names_equal(im_names a,im_names b) {
    if (a.n!=b.n) return false;
    for(word i=0;i<a.n;++i) {
        text x=a.data[i],y=b.data[i];
        if (x.n!=y.n || memcmp(x.p,y.p,(size_t)x.n)) return false;
    }
    return true;
}
"#,
    );
    // One relocation per class into a dense pool of statically named
    // fields. No per-access tuple construction or pointer to the source.
    for meta in [Metadata::Fields, Metadata::Attributes] {
        let mut reads = functions(p)
            .flat_map(|f| p.body(f).values.iter().flatten())
            .flat_map(|inst| inst.leaves());
        if !reads.any(|leaf|matches!(leaf.action,Action::HandleField(imre_ir::native::Projection::Names(m)) if m==meta)) {
            continue;
        }
        let id = table(meta);
        let mut rows = String::new();
        let mut offset = 0usize;
        let mut inherited = [None; Kind::ALL.len()];
        writeln!(out, "static const text {id}_pool[]={{").unwrap();
        for &kind in Kind::ALL {
            let names = meta.names(kind);
            if names.is_empty() {
                rows.push_str(" {NULL,0},\n");
                continue;
            }
            // Located subclasses inherit their base's attribute tuple.
            // Equal _fields on unrelated classes are distinct objects.
            let mut owner = kind;
            if meta == Metadata::Attributes && kind.schema().parent.schema().located {
                owner = kind.schema().parent;
            }
            let prior = inherited[owner as usize].replace(offset);
            let start = prior.unwrap_or(offset);
            writeln!(rows, " {{{id}_pool+{start},{}}},", names.len()).unwrap();
            if prior.is_some() {
                inherited[owner as usize] = prior;
                continue;
            }
            for &name in names {
                writeln!(out, " {{{},{}}},", quoted(name), name.len()).unwrap();
            }
            offset += names.len();
        }
        writeln!(out, "}};\nstatic const im_names {id}[]={{\n{rows}}};").unwrap();
    }
}

impl Emit<'_> {
    /// The caller has established the index bound. Iterate and collect
    /// through the same field projection used for ordinary subscriptions.
    pub(super) fn sequence_item(&self, x: &View, i: &str) -> ResultC<View> {
        let s = &x.code;
        match self.layout(x.ty) {
            Layout::Handle(Handle::Names) => Ok(View::new(Ty::TEXT, format!("({s}).data[{i}]"))),
            Layout::Handle(Handle::Items(_)) => {
                let dst = self
                    .p
                    .types
                    .syntax_items()
                    .ok_or("missing reflected item layout")?;
                let read = format!("im_field_at({s},({s}).slot,{i})");
                Ok(View::new(
                    dst,
                    self.field_value(s, read, syntax::Domain::list_item(), dst, None)?,
                ))
            }
            Layout::Handle(Handle::Children(c)) => {
                let ty = self
                    .p
                    .types
                    .lookup(&Layout::Handle(Handle::Family(*c)))
                    .ok_or("missing child layout")?;
                Ok(View::new(ty, format!("im_child({s},({s}).slot,{i})")))
            }
            _ => Err("missing native sequence projection".into()),
        }
    }
}

// Read one borrowed value, switch once, copy escaping scalar payloads,
// then release the borrow. The field tag does not escape into Python.
impl Emit<'_> {
    fn payload(&self, tag: syntax::Tag) -> ResultC<View> {
        use syntax::Tag;
        let types = &self.p.types;
        let lookup = |k| {
            types
                .lookup(&k)
                .ok_or_else(|| format!("unselected native field payload {k:?}"))
        };
        Ok(match tag {
            Tag::Missing => return Err("missing field has no payload".into()),
            Tag::Node | Tag::List => {
                let base = self
                    .p
                    .program
                    .syntax_class(Kind::Ast)
                    .ok_or("missing AST class")?;
                if tag == Tag::Node {
                    View::new(
                        lookup(Layout::Handle(Handle::Family(base)))?,
                        "(im_syntax){im_row.owner,(uint32_t)im_f.value,0}",
                    )
                } else {
                    View::new(
                        lookup(Layout::Handle(Handle::Items(base)))?,
                        "im_children(im_row,im_f.slot)",
                    )
                }
            }
            Tag::None => View::new(Ty::NONE, "0"),
            Tag::Ellipsis => View::new(
                lookup(Layout::Target(imre_analysis::Kind::Ellipsis, Ty::ERASED))?,
                "0",
            ),
            Tag::Bool => View::new(Ty::BOOL, "(im_f.value!=0)"),
            Tag::Integer => View::new(Ty::WORD, "signed_bits(im_f.value)"),
            Tag::Wide if self.p.analysis.policy.wrap() => {
                View::new(Ty::WORD, "signed_bits(im_f.value)")
            }
            Tag::Wide => View::new(Ty::INTEGER, "im_field_wide(im_row,im_f)"),
            Tag::Text => View::new(Ty::TEXT, "im_field_bytes(im_f)"),
            Tag::Bytes => View::new(Ty::BYTES, "im_field_bytes(im_f)"),
            Tag::Float => View::new(Ty::FLOAT, "from_bits(im_f.value)"),
            Tag::Imaginary => View::new(Ty::COMPLEX, "cx(0,from_bits(im_f.value))"),
        })
    }
    pub(super) fn field_value(
        &self,
        receiver: &str,
        read: String,
        domain: syntax::Domain,
        dst: Ty,
        missing: Option<String>,
    ) -> ResultC<String> {
        let mut s = format!(
            "({{ im_syntax im_row={receiver}; im_field im_f={read}; {} im_result; switch(im_f.tag) {{",
            t(dst)
        );
        if let Some(missing) = missing {
            write!(s, " case {}: {missing} break;", syntax::Tag::Missing as u32).unwrap();
        }
        for tag in domain.tags() {
            let value = self.convert(&self.payload(tag)?, dst)?;
            write!(s, " case {}: im_result={value}; break;", tag as u32).unwrap();
        }
        s.push_str(r#" default: fail(&IM_SystemError,"invalid native field discriminator"); } im_hold(im_row.owner); im_result; })"#);
        Ok(s)
    }
    pub(super) fn edit_field(
        &self,
        node: &View,
        name: &str,
        value: Option<&View>,
    ) -> ResultC<String> {
        use syntax::Tag;
        let call = |tag: Tag, num: &str, text: &str| {
            format!(
                "im_edit_field({},(text){{{},{}}},{},{num},{text})",
                node.code,
                quoted(name),
                name.len(),
                tag as u32
            )
        };
        let empty = "(text){\"\",0}";
        let Some(value) = value else {
            return Ok(call(Tag::Missing, "0", empty));
        };
        self.each(value, |v| {
            Ok(match v.ty {
                Ty::NONE => call(Tag::None, "0", empty),
                Ty::TEXT => call(Tag::Text, "0", &v.code),
                Ty::WORD => call(Tag::Integer, &v.code, empty),
                _ => return Err("unsupported native replacement".into()),
            })
        })
    }
    pub(super) fn syntax_lookup(
        &self,
        b: Builtin,
        node: &View,
        key: &View,
        default: Option<&View>,
        dst: Ty,
    ) -> ResultC<String> {
        let domain = self
            .layout(node.ty)
            .exact_kind()
            .and_then(|k| k.syntax_fields(self.p.program))
            .ok_or("unknown reflected syntax receiver")?;
        if key.ty != Ty::TEXT {
            return Err("unknown reflected syntax key".into());
        }
        let (x, name) = (&node.code, &key.code);
        let read = format!("im_find_field(im_row,{name})");
        if b == Builtin::HasAttr {
            return Ok(format!(
                "({{ im_syntax im_row={x};bool present={read}.tag!={};im_hold(im_row.owner);present; }})",
                syntax::Tag::Missing as u32
            ));
        }
        let missing = if let Some(value) = default {
            format!("im_result={};", self.convert(value, dst)?)
        } else {
            format!("im_missing_field(im_row,{name});")
        };
        self.field_value(x, read, domain, dst, Some(missing))
    }
}
