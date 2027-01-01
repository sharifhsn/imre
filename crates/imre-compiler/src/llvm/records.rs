//! Static generated record behavior shares the ordinary destruction descriptor.

use super::*;

/// Recognizes constructions whose only work after evaluating the arguments is
/// writing each field once in order. The previous record may release
/// its fields during those writes, so admit only fields with resource-free contents.
pub(super) fn replacement_fields<'a>(module: &Module, expression: &'a Expr) -> Option<&'a [Expr]> {
    if let ExprKind::Tuple(fields) = &expression.kind {
        return (module.types.time_attributes(expression.ty).is_none()
            && !module
                .types
                .may_own_file(expression.ty, &module.class_fields, true))
        .then_some(fields);
    }
    let (Type::Class(class), ExprKind::Construct { initializer, args }) =
        (expression.ty, &expression.kind)
    else {
        return None;
    };
    if args.order.iter().copied().ne(0..args.values.len())
        || !module.field_initializer(class, *initializer, args)
        || !module.class_fields[class].iter().all(|ty| {
            matches!(
                ty,
                Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes | Type::ListInt
            )
        })
    {
        return None;
    }
    Some(&args.values)
}

/// Names and field flags are shared constants. Record allocation size, field
/// offsets, and ownership operations do not depend on generated value behavior.
pub(super) fn semantics(
    module: &Module,
    ty: Type,
    fields: &[Type],
    name: &str,
    units: &mut Output,
    resource_types: &HashSet<Type>,
    repr_methods: &HashSet<usize>,
) -> String {
    let (repr, str_method) = match ty {
        Type::Class(class) => module
            .class_metadata
            .get(class)
            .map_or((None, None), |meta| (meta.repr_method, meta.str_method)),
        Type::Tuple(_) if module.types.namedtuple_definition(ty).is_some() => module
            .class_metadata
            .iter()
            .find(|meta| meta.tuple_type == Some(ty))
            .map_or((None, None), |meta| (meta.repr_method, meta.str_method)),
        _ => (None, None),
    };
    // A checked call transfers resource-bearing parameters, including an inherited
    // method's declared receiver. All other receiver parameters are borrowed.
    let takes_self = |id: usize| {
        let method = &module.functions[id];
        resource_types.contains(&method.locals[method.params[0]])
    };
    let repr_takes_self = repr.is_some_and(takes_self);
    let str_takes_self = str_method.is_some_and(takes_self);
    let str_needs_depth =
        str_method.is_some_and(|id| function_source_frame(module, repr_methods, id).is_none());
    let repr = repr.map(|id| units.function_ref(module, id));
    let str_method = str_method.map(|id| units.function_ref(module, id));
    let output = units.entry_buffer();
    let named = module.types.tuple_metadata(ty);
    // These field owners can be dropped without scheduling child records.
    let scalar_fields = fields.iter().all(|&field| {
        matches!(
            module.types.payload(field).unwrap_or(field).word_kind(),
            WordKind::None
                | WordKind::Bool
                | WordKind::Int
                | WordKind::Float
                | WordKind::Str
                | WordKind::Bytes
                | WordKind::Enum
        )
    });
    let display = (u32::from(repr_takes_self) << 7)
        | (u32::from(repr.is_some()) << 8)
        | (u32::from(str_method.is_some()) << 9)
        | (u32::from(str_takes_self) << 10)
        | (u32::from(str_needs_depth) << 12);
    let (kind, flags, class_name, qualified_name, fields) = match ty {
        Type::Class(class) => {
            let Some(metadata) = module.class_metadata.get(class) else {
                return "null".to_owned();
            };
            let flags = u32::from(metadata.field_equality)
                | (u32::from(metadata.dataclass_repr) << 1)
                | (u32::from(metadata.toml_hash) << 2)
                | (u32::from(metadata.value_struct) << 3)
                | (u32::from(scalar_fields) << 6)
                | display
                | (u32::from(metadata.async_str) << 11)
                | (metadata
                    .attribute_type
                    .map_or(0, |payload| payload.word_kind() as u32)
                    << 16)
                | (u32::from(module.types.identity_key(ty)) << 15)
                | (u32::from(!metadata.traced_slots.is_empty()) << 13)
                | (u32::from(metadata.traced_slots.iter().any(|&slot| {
                    // A tuple in an adjacency list can be retained
                    // independently of its list, like a capture frame.
                    // Walk its actual owner count before cutting edges.
                    let ty = module.class_fields[class][slot];
                    matches!(ty, Type::Callable(_))
                        || module
                            .types
                            .element(ty)
                            .is_some_and(|item| matches!(item, Type::Tuple(_)))
                })) << 14);
            // Trace strong edges in physical slots even if the constructor
            // never initialized a public field at this offset.
            let layout = (0..module.class_fields[class].len()).map(|index| {
                let traced = u32::from(metadata.traced_slots.binary_search(&index).is_ok()) << 3;
                metadata.fields.get(index).map_or(("", traced), |field| {
                    (
                        field.name.as_str(),
                        u32::from(field.compare) | (u32::from(field.repr) << 1) | traced,
                    )
                })
            });
            (
                0,
                flags,
                metadata.name.as_str(),
                metadata.qualified_name.as_str(),
                field_metadata(output, name, layout),
            )
        }
        Type::ModuleSpec(_) => {
            let layout = [
                ("name", 2),
                ("loader", 2),
                ("origin", 2),
                ("loader_state", 0),
                ("submodule_search_locations", 2),
                ("_uninitialized_submodules", 0),
                ("_set_fileattr", 0),
                ("_cached", 0),
            ];
            (
                2,
                2,
                "ModuleSpec",
                "_frozen_importlib.ModuleSpec",
                field_metadata(output, name, layout.into_iter()),
            )
        }
        Type::Range => return "null".to_owned(),
        Type::SysImplementation => (
            0,
            2,
            "namespace",
            "namespace",
            field_metadata(
                output,
                name,
                crate::version::IMPLEMENTATION
                    .iter()
                    .map(|field| (*field, 2)),
            ),
        ),
        Type::CompletedProcess(capture, _) => {
            let layout = [
                ("args", true),
                ("returncode", true),
                ("stdout", capture.stdout),
                ("stderr", capture.stderr),
            ]
            .into_iter()
            .map(|(field, repr)| (field, u32::from(repr) << 1));
            (
                0,
                2,
                "CompletedProcess",
                "subprocess.CompletedProcess",
                field_metadata(output, name, layout),
            )
        }
        Type::Tuple(_) if named.is_some() => {
            let declaration = named.as_ref().unwrap();
            // stat_result appends raw numeric attributes after the visible tuple.
            let leaf = scalar_fields && module.types.is_plain_or_declared_tuple(ty);
            let flags = 3
                | display
                | (u32::from(leaf) << 6)
                | (u32::from(module.types.is_stat_result(ty)) << 3)
                | (u32::from(module.types.time_attributes(ty).is_some()) << 4);
            (
                1,
                flags,
                declaration.name.as_str(),
                declaration.name.as_str(),
                field_metadata(
                    output,
                    name,
                    declaration.fields.iter().map(|field| (field.as_str(), 3)),
                ),
            )
        }
        Type::Tuple(_) => {
            // Private frames can also have tuple-shaped storage. Only a Python tuple
            // display gets the same exact-type flag as a runtime-built tuple.
            let exact = module.types.is_plain_or_declared_tuple(ty);
            let leaf = exact && scalar_fields;
            let hashed =
                module.types.tuple_origin(ty) == Some(crate::types::TupleOrigin::HashedRecord);
            let flags =
                3 | (u32::from(exact) << 5) | (u32::from(leaf) << 6) | (u32::from(hashed) << 16);
            if let Some(edges) = module.types.recursive_slots(ty) {
                // Trace only the tuple slots closing recursive list aliases.
                // Indirect owners in lists, maps and union arms can keep a
                // tuple alive independently of the graph's original root.
                let layout = (0..fields.len()).map(|i| ("", u32::from(edges.contains(&i)) << 3));
                (
                    1,
                    flags | (1 << 13) | (1 << 14),
                    "",
                    "",
                    field_metadata(output, name, layout),
                )
            } else {
                (1, flags, "", "", "null".to_owned())
            }
        }
        _ => unreachable!("only public record layouts have value behavior"),
    };
    let names = |output: &mut String, prefix: &str, value: &str| {
        if value.is_empty() {
            return "ptr null, i64 0".to_owned();
        }
        let symbol = format!("repr_{prefix}_{name}");
        write_private_bytes(output, &symbol, value);
        format!("ptr @{symbol}, i64 {}", value.len())
    };
    let class_name = names(output, "name", class_name);
    let qualified_name = names(output, "qualified", qualified_name);
    let (method_types, methods) = match (repr, str_method) {
        (repr, Some(string)) => {
            // The str extension follows the existing repr slot even when only str is defined.
            let repr = repr.map_or_else(|| "null".to_owned(), |symbol| format!("@{symbol}"));
            (", ptr, ptr", format!(", ptr {repr}, ptr @{string}"))
        }
        (Some(symbol), None) => (", ptr", format!(", ptr @{symbol}")),
        (None, None) => ("", String::new()),
    };
    writeln!(
        output,
        "@semantics_{name} = private constant {{ i32, i32, ptr, i64, ptr, i64, ptr{method_types} }} {{ i32 {kind}, i32 {flags}, {class_name}, {qualified_name}, ptr {fields}{methods} }}"
    )
    .unwrap();
    format!("@semantics_{name}")
}

fn field_metadata<'a>(
    output: &mut String,
    name: &str,
    layout: impl Iterator<Item = (&'a str, u32)>,
) -> String {
    let mut fields = Vec::new();
    for (index, (field, flags)) in layout.enumerate() {
        if field.is_empty() {
            // Hidden slots have no display name, but the collector must
            // still see the ownership flags at their physical offsets.
            fields.push(format!(
                "{{ ptr, i64, i32 }} {{ ptr null, i64 0, i32 {flags} }}"
            ));
            continue;
        }
        let symbol = format!("repr_field_{name}_{index}");
        write_private_bytes(output, &symbol, field);
        fields.push(format!(
            "{{ ptr, i64, i32 }} {{ ptr @{symbol}, i64 {}, i32 {flags} }}",
            field.len()
        ));
    }
    writeln!(
        output,
        "@repr_fields_{name} = private constant [{} x {{ ptr, i64, i32 }}] [{}]",
        fields.len(),
        fields.join(", ")
    )
    .unwrap();
    format!("@repr_fields_{name}")
}

impl Emitter<'_, '_> {
    /// Formatting borrows the exact typed root and returns a single owned string.
    pub(super) fn value_text(&mut self, function: &str, value: &Value) -> Value {
        let word = self.word(value);
        let operand = self.checked_pointer(format!(
            "call ptr @{function}(i64 {word}, i32 {})",
            representation_kind(value.ty, &self.module.types)
        ));
        self.owned(Value {
            ty: Type::Str,
            operand,
            small_integer: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn hidden_owner_flags_survive_missing_display_names() {
        let mut out = String::new();
        super::field_metadata(
            &mut out,
            "physical",
            [("name", 3), ("", 0), ("", 8)].into_iter(),
        );
        let owners = out
            .lines()
            .find(|s| s.starts_with("@repr_fields_physical ="))
            .unwrap();
        assert!(owners.contains("ptr null, i64 0, i32 0"));
        assert!(owners.ends_with("ptr null, i64 0, i32 8 }]"));
    }

    #[test]
    fn nullable_scalar_named_tuple_has_sized_allocation_and_leaf_cleanup() {
        let ir = compile(
            "from typing import NamedTuple\nclass Row(NamedTuple):\n    n: int\n    name: str | None\nprint(Row(1, None))\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(ir.lines().any(|line| {
            line.contains("call ptr @imre_record_try_new_sized(ptr @layout_tuple_")
                && line.ends_with(", i64 2)")
        }));
        assert!(
            ir.lines()
                .any(|line| line.starts_with("@semantics_tuple_")
                    && line.contains("{ i32 1, i32 67,"))
        );
    }

    #[test]
    fn a_computed_field_replacement_transfers_its_temporary_owner() {
        let source = include_str!("../../../../tests/fixtures/classes/field_transfers.py");
        for plain_native in [false, true] {
            let ir = compile(
                source,
                &CompileOptions {
                    plain_native,
                    ..CompileOptions::default()
                },
            )
            .unwrap();
            let function = ir
                .split("\ndefine ")
                .find(|f| f.contains("call i64 @int_add(") && f.contains("store ptr"))
                .unwrap();
            let line = function
                .lines()
                .find(|s| s.contains("call i64 @int_add("))
                .unwrap();
            let result = line.split_whitespace().next().unwrap();
            assert!(function.contains(&format!("store i64 {result},")));
            assert_eq!(
                function.contains(&format!("call void @retain_int_nonzero(i64 {result})")),
                plain_native
            );
        }
    }

    #[test]
    fn grouped_rows_transfer_fields_and_only_build_empty_lists_on_misses() {
        let source = include_str!("../../../../tests/fixtures/tuple_keys/grouped_records.py");
        for plain_native in [false, true] {
            let ir = compile(
                source,
                &CompileOptions {
                    plain_native,
                    ..CompileOptions::default()
                },
            )
            .unwrap();
            let body = ir
                .split("\ndefine ")
                .find(|body| body.contains("call i64 @imre_dict_setdefault("))
                .unwrap();
            assert_eq!(body.contains("call i8 @fn_"), plain_native);
            let eager = body.matches("call i64 @imre_dict_setdefault(").count();
            assert_eq!(eager, if plain_native { 2 } else { 1 });
            if !plain_native {
                let (_, lookup) = body.split_once("call i32 @imre_dict_try_group(").unwrap();
                let (_, miss) = lookup.split_once("call ptr @imre_seq_new(").unwrap();
                assert!(miss.contains("call i32 @imre_dict_set("));
            }
        }
    }

    #[test]
    fn reading_a_tuple_field_only_needs_its_llvm_type() {
        let ir = compile(
            "def read(row: tuple[int, str]) -> int:\n    return row[0]\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(
            ir.lines()
                .any(|line| line.starts_with("%tuple_") && line.ends_with(" = type { i64, i64 }"))
        );
        assert!(!ir.contains("@layout_tuple_"));
        assert!(!ir.contains("@layout_completed_process ="));
    }

    #[test]
    fn repr_checks_for_failure_before_using_the_result() {
        let source = "from collections import Counter\ncounts: Counter[int] = Counter()\ntry:\n    print(len(repr(counts)))\nexcept MemoryError:\n    print(0)\n";
        let ir = compile(source, &CompileOptions::default()).unwrap();
        let mut lines = ir
            .lines()
            .skip_while(|line| !line.contains(" = call ptr @imre_value_repr("));
        let result = lines.next().unwrap().trim().split_once(" = ").unwrap().0;
        assert!(
            lines
                .next()
                .unwrap()
                .contains(&format!("icmp eq ptr {result}, null"))
        );
        assert!(lines.next().unwrap().trim_start().starts_with("br i1 "));
    }

    #[test]
    fn loop_record_replacement_requires_only_resource_free_field_stores() {
        let compile = |source| compile(source, &CompileOptions::default()).unwrap();
        let eligible = compile(include_str!(
            "../../../../tests/fixtures/classes/record_reuse.py"
        ));
        assert!(eligible.contains("call ptr @imre_record_try_cached_result("));

        let list_fields = compile(include_str!(
            "../../../../tests/fixtures/classes/record_reuse_list.py"
        ));
        let cached = "call ptr @imre_record_try_cached_result(";
        assert!(list_fields.contains(cached));
        let streams = list_fields
            .split("\ndefine ")
            .find(|body| body.contains("call ptr @imre_text_open("))
            .unwrap();
        assert!(!streams.contains(cached));

        let ordinary = compile(
            r#"
from dataclasses import dataclass
from typing import TextIO

@dataclass(repr=False, eq=False)
class Streams:
    handles: list[TextIO]

@dataclass
class Logged:
    number: int

    def __post_init__(self) -> None:
        print(self.number)

def keep(streams: list[TextIO]) -> None:
    for i in range(2):
        holder = Streams(streams)
        logged = Logged(i)
        print(len(holder.handles) + logged.number)
"#,
        );
        assert!(!ordinary.contains("call ptr @imre_record_try_cached_result("));
    }
}
