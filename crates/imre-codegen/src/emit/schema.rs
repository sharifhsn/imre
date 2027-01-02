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
    if (i<0 || i>=xs.n) fail("IndexError","tuple index out of range");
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
