//! Typed, nonmoving storage. The first block belongs to the caller's
//! activation. Never pass its address to free. Later blocks are private
//! untraced memory, so only layouts closed over this family may use them.
use super::*;

pub(super) fn declare(p: &Plan<'_>, out: &mut String) {
    for (class, r) in &p.regions {
        let id = class.index();
        let width = r.width;
        let count = r.slab;
        writeln!(
            out,
            r#"
_Static_assert(sizeof(struct record{id}) <= {width}, "region record size");
struct im_slab_{id} {{
    struct im_slab_{id} *prev;
    struct record{id} cells[{count}];
}};
struct im_region_{id} {{
    struct im_slab_{id} *last;
    struct record{id} *next;
    size_t left;
}};
_Static_assert(sizeof(struct im_region_{id}) <= 24, "region header size");
static inline struct record{id} *im_take_{id}(struct im_region_{id} *a) {{
    if (!a->left) {{
        struct im_slab_{id} *b = (struct im_slab_{id} *)malloc(sizeof(*b));
        if (!b) fail(&IM_MemoryError, "record allocation failed");
        b->prev = a->last;
        a->last = b;
        a->next = b->cells;
        a->left = {count};
    }}
    --a->left;
    struct record{id} *p = a->next++;
    memset(p, 0, sizeof(*p));
    return p;
}}
static inline void im_end_{id}(struct im_region_{id} *a) {{
    while (a->last) {{
        struct im_slab_{id} *b = a->last;
        a->last = b->prev;
        free(b);
    }}
}}"#
        )
        .unwrap();
    }
}

impl Emit<'_> {
    pub(super) fn own_regions(&self, out: &mut String) {
        // Clang runs cleanup on returns and during C++ unwinding. No
        // suspended function can own or retain a pointer into this area.
        for (class, r) in &self.p.regions {
            if r.proof.owners.contains(&self.f) {
                let id = class.index();
                let n = r.inline;
                writeln!(out, " struct record{id} local_{id}[{n}];").unwrap();
                writeln!(out," struct im_region_{id} owned_{id} __attribute__((cleanup(im_end_{id}))) = {{NULL, local_{id}, {n}}};").unwrap();
            }
        }
    }
}
