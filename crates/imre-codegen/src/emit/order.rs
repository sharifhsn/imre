//! Specialize a stable sort to each reachable element layout. Compare
//! records in place without decorating every element or deep-copying
//! mutable rows. Unsupported comparisons never enter an unchecked sort.
use super::*;
use std::collections::BTreeSet;

fn compare(p: &Plan<'_>, ty: Ty, done: &mut BTreeSet<Ty>, out: &mut String) -> ResultC<()> {
    if !done.insert(ty) {
        return Ok(());
    }
    let id = t(ty);
    let result = match p.types.get(ty) {
        Layout::Word | Layout::Bool => "return (a>b)-(a<b);".to_owned(),
        Layout::Integer => "return int_cmp(a,b);".to_owned(),
        Layout::Text | Layout::Bytes => "return text_cmp(a,b);".to_owned(),
        Layout::Tuple(parts) => {
            let mut code = String::new();
            for (i, &field) in parts.iter().enumerate() {
                compare(p, field, done, out)?;
                writeln!(
                    code,
                    " int c{i}=compare_{}(a.a{i},b.a{i}); if (c{i}) return c{i};",
                    t(field)
                )
                .unwrap();
            }
            code.push_str(" return 0;");
            code
        }
        Layout::List(field, extent) => {
            compare(p, *field, done, out)?;
            let (a, b) = match extent {
                Extent::Inline(n) => (n.to_string(), n.to_string()),
                Extent::Resizable | Extent::Narrow(_) => ("a->n".to_owned(), "b->n".to_owned()),
            };
            format!(
                "if(a==b)return 0;
 word n={a},m={b};
 for(word i=0;i<n && i<m;i++) {{
   int cmp=compare_{}(a->data[i],b->data[i]);
   if(cmp)return cmp;
 }}
 return (n>m)-(n<m);",
                t(*field)
            )
        }
        Layout::Erased => "return 0;".to_owned(), // element of an empty list
        other => return Err(format!("sort needs a native order for {other:?}")),
    };
    writeln!(
        out,
        "static inline int compare_{id}({id} a,{id} b) {{ {result} }}"
    )
    .unwrap();
    Ok(())
}

pub(super) fn declare(p: &Plan<'_>, out: &mut String) -> Result<(), Problem> {
    let mut sorts = BTreeSet::new();
    let mut orders = BTreeSet::new();
    for f in functions(p) {
        let code = &p.program.function(f).body;
        let plan = p.body(f);
        for (index, inst) in plan.values.iter().enumerate() {
            let Some(inst) = inst else { continue };
            for leaf in inst.leaves() {
                let v = Value::at(index);
                let ty = match leaf.action {
                    Action::Native(Builtin::Sorted) => leaf.ty,
                    Action::Member(Member::Sort) => plan.ty(code.args(v)[0]),
                    _ => continue,
                };
                let Layout::List(item, extent) = p.types.get(ty) else {
                    return Err(p.program.at(f, v, "sorting requires a typed list"));
                };
                let storage = element_type(*item, *extent);
                if sorts.insert(storage.clone()) {
                    compare(p, *item, &mut orders, out).map_err(|e| p.program.at(f, v, e))?;
                    let alloc = if abi::pointer_free(&p.types, *item) {
                        "atomic_heap"
                    } else {
                        "heap"
                    };
                    out.push_str(
                        &include_str!("../../runtime/order.h")
                            .replace("compare_ITEM", &format!("compare_{}", t(*item)))
                            .replace("ITEM", &storage)
                            .replace("ALLOC", alloc),
                    );
                }
            }
        }
    }
    Ok(())
}

impl Emit<'_> {
    pub(super) fn sort(
        &self,
        x: &View,
        args: &[View],
        keys: &[Symbol],
        out: &mut String,
    ) -> ResultC<()> {
        let Layout::List(item, extent) = self.layout(x.ty) else {
            return Err("expected list to sort".into());
        };
        let [key, reverse] = imre_ir::native::ORDER.bind(self.p.program, args, keys)?;
        if key.is_some_and(|v| v.ty != Ty::NONE) {
            return Err("missing key function".into());
        }
        // Python 3.14 tests reverse for truth after materializing the
        // iterable. It does not require an index or limit it to a C int.
        let reverse = match reverse {
            Some(arg) => self.truth(arg)?,
            None => "false".into(),
        };
        writeln!(
            out,
            " order_{}(({})->data,{},{});",
            element_type(*item, *extent),
            x.code,
            self.length(x)?,
            reverse
        )
        .unwrap();
        Ok(())
    }
}
