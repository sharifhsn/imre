use super::*;
use imre_analysis::ListOp;

impl Emit<'_> {
    /// A fresh list is initialized exactly once at its original SSA
    /// definition. Spills share the same no-resize proof as a local room.
    pub(super) fn list_storage(
        &self,
        dst: &View,
        n: &str,
        placement: Allocation,
        out: &mut String,
    ) -> ResultC<()> {
        let id = t(dst.ty);
        let r = &dst.code;
        match placement {
            Allocation::Buffer => {
                writeln!(out, " if({n}>{r}->capacity) {r}=packed_{id}({n});").unwrap()
            }
            Allocation::Packed => writeln!(out, " {r}=packed_{id}({n});").unwrap(),
            Allocation::None => writeln!(out, " {r}=new_{id}({n});").unwrap(),
            _ => return Err("invalid list placement".into()),
        }
        Ok(())
    }

    /// Copy after reserving the destination. Never cache a data pointer
    /// across growth, since the input may be the very same list.
    fn copy_list(
        &self,
        x: &View,
        dst: &View,
        offset: &str,
        count: &str,
        out: &mut String,
    ) -> ResultC<()> {
        let (Layout::List(item, srce), Layout::List(result, dste)) =
            (self.layout(x.ty), self.layout(dst.ty))
        else {
            return Err("copy requires two lists".into());
        };
        let (r, s) = (&dst.code, &x.code);
        if item == result && srce.word_storage() == dste.word_storage() {
            writeln!(out," if({count}) memcpy({r}->data+{offset},{s}->data,(size_t){count}*sizeof(*{r}->data));").unwrap();
        } else if *item == Ty::ERASED {
            // An empty list has no item conversion. An erased singleton
            // would need to reconstruct the corresponding logical value.
            writeln!(
                out,
                " if({count}) fail(&IM_RuntimeError,\"missing payload layout\");"
            )
            .unwrap();
        } else {
            let value = self.convert(&View::new(*item, format!("{s}->data[j]")), *result)?;
            writeln!(
                out,
                " for(word j=0;j<{count};j++) {r}->data[{offset}+j]={value};"
            )
            .unwrap();
        }
        Ok(())
    }

    pub(super) fn sequence(
        &self,
        op: ListOp,
        args: &[View],
        dst: &View,
        placement: Allocation,
        out: &mut String,
    ) -> ResultC<()> {
        let source = &args[op.source()];
        let other = &args[1 - op.source()];
        let id = t(dst.ty);
        let (r, s) = (&dst.code, &source.code);
        writeln!(out, " {{ word first={}, total;", self.length(source)?).unwrap();
        if op.both() {
            writeln!(out," word second={}; if (__builtin_add_overflow(first,second,&total)) fail(&IM_MemoryError,\"list is too large\");",self.length(other)?).unwrap();
        } else {
            let count = self.as_int(other, Ty::WORD)?;
            writeln!(out," word count={count}; if(count<0)count=0; if (__builtin_mul_overflow(first,count,&total)) fail(&IM_MemoryError,\"list is too large\");").unwrap();
        }
        if op.in_place() {
            writeln!(out, " {r}={s}; reserve_{id}({r},total);").unwrap();
        } else {
            self.list_storage(dst, "total", placement, out)?;
        }
        if op.both() {
            if !op.in_place() {
                self.copy_list(source, dst, "0", "first", out)?;
            }
            self.copy_list(other, dst, "first", "second", out)?;
        } else {
            writeln!(out, " if(total) {{").unwrap();
            if !op.in_place() {
                self.copy_list(source, dst, "0", "first", out)?;
            }
            // Replicate a typed span. This copies references and never the
            // records to which those references point.
            writeln!(out," for(word done=first;done<total;) {{ word n=done<total-done?done:total-done; memcpy({r}->data+done,{r}->data,(size_t)n*sizeof(*{r}->data)); done+=n; }}").unwrap();
            if op.in_place() {
                writeln!(out, " }} else {{ {r}->data=NULL; {r}->capacity=0;").unwrap();
            }
            writeln!(out, " }}").unwrap();
        }
        writeln!(out, " {r}->n=total; }}").unwrap();
        Ok(())
    }
}
