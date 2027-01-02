use super::*;

impl Emit<'_> {
    pub(super) fn constant(&self, value: imre_ir::Constant, dst: Ty) -> ResultC<String> {
        use imre_ir::Constant::*;
        match value {
            Float(bits) => self.convert(
                &View::new(Ty::FLOAT, format!("from_bits(UINT64_C({bits}))")),
                dst,
            ),
            Integer(n) => self.convert(
                &View::new(Ty::WORD, format!("signed_bits(UINT64_C({}))", n as u64)),
                dst,
            ),
            Text(s) => {
                let text = self.p.program.name(s);
                self.convert(
                    &View::new(
                        Ty::TEXT,
                        format!("(text){{{},{}}}", quoted(text), text.len()),
                    ),
                    dst,
                )
            }
            Object(id) => {
                let record = self.p.program.catalog.object(id);
                if !record.sequence {
                    return Ok("0".into());
                }
                let Layout::Tuple(parts) = self.layout(dst) else {
                    return Err("missing struct sequence layout".into());
                };
                let mut values = Vec::new();
                for (&(_, v), &ty) in record.fields.iter().zip(parts) {
                    values.push(self.constant(v, ty)?);
                }
                Ok(format!("({}){{{}}}", t(dst), values.join(",")))
            }
        }
    }
}
