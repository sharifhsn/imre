//! Direct calls into the native runtime for scalar standard-library functions.
use super::*;

impl Emitter<'_, '_> {
    pub(super) fn native_runtime_call(
        &mut self,
        symbol: &'static str,
        args: &[Operand],
        returns: Type,
    ) -> Value {
        let is_bytes = |operand: &Operand| i32::from(operand.value.ty == Type::Bytes);
        match symbol {
            // Named URL results are written into a fresh record of the caller's layout.
            "imre_net_url_parse" => {
                let (url, scheme) = (&args[0].value.operand, &args[1].value.operand);
                let (bytes, scheme_bytes) = (is_bytes(&args[0]), is_bytes(&args[1]));
                let fragments =
                    self.instruction(format!("zext i1 {} to i32", args[2].value.operand));
                let result = self.record(returns);
                self.checked_line(format!(
                    "call void @imre_net_url_parse(ptr {url}, i32 {bytes}, ptr {scheme}, i32 {scheme_bytes}, i32 {fragments}, ptr {})",
                    result.operand
                ));
                result
            }
            "imre_net_url_defrag" => {
                let bytes = is_bytes(&args[0]);
                let result = self.record(returns);
                self.checked_line(format!(
                    "call void @imre_net_url_defrag(ptr {}, i32 {bytes}, ptr {})",
                    args[0].value.operand, result.operand
                ));
                result
            }
            "imre_net_url_unparse" => {
                let bytes = i32::from(returns == Type::Bytes);
                let operand = self.checked_pointer(format!(
                    "call ptr @imre_net_url_unparse(ptr {}, i32 {bytes})",
                    args[0].value.operand
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            "imre_net_getaddrinfo" => {
                let row = self.module.types.element(returns).unwrap();
                let row_layout = self.output.record_layout(row);
                let address = self.module.types.fields(row).unwrap()[4];
                let address_layout = self.output.record_layout(address);
                let [host, port, family, ty, proto, flags] =
                    [0, 1, 2, 3, 4, 5].map(|index| args[index].value.operand.clone());
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_net_getaddrinfo(ptr {host}, i64 {port}, i64 {family}, i64 {ty}, \
                     i64 {proto}, i64 {flags}, ptr @{row_layout}, ptr @{address_layout})"
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            "imre_net_create_connection" => {
                let source = args.get(4).map_or("null", |source| source.value.operand.as_str());
                let operand = self.checked_instruction(format!(
                    "call ptr @imre_net_create_connection(ptr {}, double {}, i1 {}, i1 {}, ptr {source})",
                    args[0].value.operand,
                    args[1].value.operand,
                    args[2].value.operand,
                    args[3].value.operand
                ));
                self.owned(Value {
                    ty: returns,
                    operand,
                    small_integer: false,
                })
            }
            _ => {
                let values: Vec<_> = args.iter().map(|operand| &operand.value).collect();
                if returns == Type::None {
                    self.void_call(symbol, &values);
                    none()
                } else {
                    self.call(symbol, returns, &values)
                }
            }
        }
    }
}
