use super::*;

fn node<'a>(n: Node<'a>, field: &str) -> Node<'a> {
    let Some(Value::Node(child)) = n.field(field) else {
        panic!("expected node in {field}")
    };
    child
}
fn list<'a>(n: Node<'a>, field: &str) -> Sequence<'a> {
    let Some(Value::List(children)) = n.field(field) else {
        panic!("expected list in {field}")
    };
    children
}
fn child<'a>(n: Node<'a>, field: &str, idx: usize) -> Node<'a> {
    let Some(Value::Node(child)) = list(n, field).get(idx) else {
        panic!("expected child in {field}")
    };
    child
}

#[test]
fn id_boundaries_and_locations() {
    let arena = parse("π = x + y + z\r\nπ = y\r", Options::default()).unwrap();
    assert!(arena.view(0).is_none());
    assert!(arena.view(u32::MAX).is_none());
    assert_eq!(arena.node_count(), arena.root().id().get() as usize);
    let root = arena.root();
    assert!(root.locations().is_none());
    assert!(root.field("missing").is_none());
    let first = child(root, "body", 0);
    let rhs = node(first, "value");
    let x = node(node(rhs, "left"), "left");
    assert!(x.kind().is_a(Kind::PythonExpr));
    assert!(x.kind().is_a(Kind::Ast));
    assert!(!x.kind().is_a(Kind::PythonStmt));
    assert_eq!(x.locations().unwrap().0, Position { line: 1, column: 5 });
    assert_eq!(child(root, "body", 1).locations().unwrap().0.line, 2);
    assert_eq!(node(rhs, "op").id(), node(node(rhs, "left"), "op").id());
    assert!(node(rhs, "op").range().is_none());
    for &kind in Kind::ALL {
        assert_eq!(Kind::named(kind.schema().name), Some(kind));
        for (i, field) in kind.schema().fields.iter().enumerate() {
            assert_eq!(kind.field_index(field.name), Some(i));
        }
    }
}

#[test]
fn optional_values_are_not_empty_strings_or_missing_attributes() {
    let mut arena = parse("a = u''", Options::default()).unwrap();
    let assignment = child(arena.root(), "body", 0);
    let name = child(assignment, "targets", 0).id();
    let constant = node(assignment, "value");
    assert!(matches!(constant.field("kind"), Some(Value::Text("u"))));
    assert!(
        matches!(constant.field("value"),Some(Value::Literal(Literal::Text(s))) if s.is_empty())
    );
    let id = constant.id();
    assert_eq!(
        arena.edit(name, "id", Edit::None),
        Err(EditError::Incompatible)
    );
    assert_eq!(
        arena.edit(id, "value", Edit::None),
        Err(EditError::Incompatible)
    );
    arena.edit(id, "kind", Edit::None).unwrap();
    let through_parent = node(child(arena.root(), "body", 0), "value");
    assert!(matches!(through_parent.field("kind"), Some(Value::None)));
    assert!(through_parent.field("unknown").is_none());
}

#[test]
fn preserves_field_order_list_holes_and_constant_types() {
    let src = "def f(a, /, *, b, c=0x10000000000000000):\n return {**a, b: None}";
    let arena = parse(src, Options::default()).unwrap();
    let function = child(arena.root(), "body", 0);
    let args = node(function, "args");
    assert_eq!(
        args.fields().map(|(key, _)| key).collect::<Vec<_>>(),
        [
            "posonlyargs",
            "args",
            "vararg",
            "kwonlyargs",
            "kw_defaults",
            "kwarg",
            "defaults"
        ]
    );
    let defaults = list(args, "kw_defaults");
    assert!(matches!(defaults.get(0), Some(Value::None)));
    assert!(defaults.get(2).is_none());
    assert!(matches!(child(args,"kw_defaults",1).field("value"),
        Some(Value::Literal(Literal::BigInteger(n))) if n.to_string()=="18446744073709551616"));
    let dict = node(child(function, "body", 0), "value");
    assert!(matches!(list(dict, "keys").get(0), Some(Value::None)));
    assert!(matches!(
        child(dict, "values", 1).field("value"),
        Some(Value::Literal(Literal::None))
    ));
}

#[test]
fn schema_attributes_distinguish_stored_lines_and_source_locations() {
    let arena = parse(
        "π = 1\n# type: ignore[attr-defined]\n",
        Options {
            type_comments: true,
            ..Options::default()
        },
    )
    .unwrap();
    let root = arena.root();
    let stmt = child(root, "body", 0);
    let comment = child(root, "type_ignores", 0);
    assert!(root.attribute("lineno").is_none());
    assert!(comment.locations().is_none());
    assert!(matches!(
        comment.kind().attribute("lineno"),
        Some(Attribute::Field(0))
    ));
    assert!(matches!(
        comment.attribute("lineno"),
        Some(Value::Integer(2))
    ));
    assert!(comment.attribute("col_offset").is_none());
    assert!(matches!(
        stmt.kind().attribute("lineno"),
        Some(Attribute::Location(0))
    ));
    assert!(matches!(stmt.attribute("lineno"), Some(Value::Integer(1))));
    assert!(matches!(
        stmt.attribute("end_col_offset"),
        Some(Value::Integer(6))
    ));
    for &kind in Kind::ALL {
        for (i, field) in kind.schema().fields.iter().enumerate() {
            assert_eq!(kind.attribute(field.name), Some(Attribute::Field(i)));
            assert_eq!(Metadata::Fields.names(kind)[i], field.name);
        }
        assert_eq!(kind.attribute("_fields"), kind.attribute("__match_args__"));
        assert!(kind.attribute("_attributes").is_some());
        assert!(kind.attribute("not_an_ast_attribute").is_none());
        for (index, &name) in Metadata::Attributes.names(kind).iter().enumerate() {
            assert_eq!(kind.attribute(name), Some(Attribute::Location(index)));
        }
    }
}

#[test]
fn real_tokens_control_type_comments_and_feature_gates() {
    let src = "# type: ignore[tag]\nx = '# type: str' # type: str\n";
    let opts = Options {
        type_comments: true,
        ..Options::default()
    };
    let arena = parse(src, opts).unwrap();
    let root = arena.root();
    let ignore = child(root, "type_ignores", 0);
    assert!(matches!(ignore.field("lineno"), Some(Value::Integer(1))));
    assert!(matches!(ignore.field("tag"), Some(Value::Text("[tag]\n"))));
    assert!(matches!(
        child(root, "body", 0).field("type_comment"),
        Some(Value::Text("str"))
    ));
    let plain = parse(src, Options::default()).unwrap();
    assert!(list(plain.root(), "type_ignores").is_empty());
    assert!(parse("pass # type: int", opts).is_err());
    assert!(
        parse(
            "match x:\n case _: pass",
            Options {
                feature_minor: 9,
                ..opts
            }
        )
        .is_err()
    );
    assert!(
        parse(
            "a=1\nb=2",
            Options {
                mode: Mode::Single,
                ..opts
            }
        )
        .is_err()
    );
    let value = parse(
        "f'{x=!r:>{w}}'",
        Options {
            mode: Mode::Eval,
            ..opts
        },
    )
    .unwrap();
    let string = node(value.root(), "body");
    assert_eq!(string.kind(), Kind::JoinedStr);
    let formatted = child(string, "values", 1);
    assert!(matches!(
        formatted.field("conversion"),
        Some(Value::Integer(114))
    ));
    assert_eq!(
        child(node(formatted, "format_spec"), "values", 1).kind(),
        Kind::FormattedValue
    );
}

#[test]
fn edits_share_node_identity_but_never_change_the_parsed_spans() {
    let mut arena = parse(
        "x = 1\n# type: ignore[x]\n",
        Options {
            type_comments: true,
            ..Options::default()
        },
    )
    .unwrap();
    let stmt = child(arena.root(), "body", 0);
    let span = stmt.range();
    let id = stmt.id();
    let note = child(arena.root(), "type_ignores", 0).id();
    assert!(arena.changes.is_none());
    assert_eq!(
        arena.edit(id, "missing", Edit::Delete),
        Err(EditError::Missing)
    );
    assert_eq!(
        arena.edit(id, "value", Edit::None),
        Err(EditError::Incompatible)
    );
    assert!(arena.changes.is_none());
    arena.edit(id, "lineno", Edit::Integer(61)).unwrap();
    arena.edit(note, "lineno", Edit::Integer(9)).unwrap();
    let stmt = child(arena.root(), "body", 0);
    assert_eq!(stmt.range(), span);
    assert!(matches!(stmt.attribute("lineno"), Some(Value::Integer(61))));
    let tag = arena.view(note.get()).unwrap();
    assert!(matches!(tag.at(0), Some(Value::Integer(9))));
    assert!(matches!(tag.attribute("lineno"), Some(Value::Integer(9))));
    assert!(matches!(tag.parsed_at(0), Some(Value::Integer(2))));
    assert!(tag.locations().is_none());
    for (node, name) in [
        (id, "lineno"),
        (note, "lineno"),
        (note, "tag"),
        (id, "targets"),
    ] {
        arena.edit(node, name, Edit::Delete).unwrap();
        assert!(arena.view(node.get()).unwrap().attribute(name).is_none());
        assert_eq!(
            arena.edit(node, name, Edit::Delete),
            Err(EditError::Missing)
        );
    }
    for name in ["end_lineno", "end_col_offset", "type_comment"] {
        arena.edit(id, name, Edit::Delete).unwrap();
        assert!(matches!(
            arena.view(id.get()).unwrap().attribute(name),
            Some(Value::None)
        ));
        assert_eq!(arena.edit(id, name, Edit::Delete), Err(EditError::Missing));
        arena.edit(id, name, Edit::None).unwrap();
        arena.edit(id, name, Edit::Delete).unwrap();
    }
    let stmt = arena.view(id.get()).unwrap();
    assert_eq!(
        stmt.fields().map(|(n, _)| n).collect::<Vec<_>>(),
        ["value", "type_comment"]
    );
    assert!(matches!(stmt.parsed_at(0), Some(Value::List(_))));
    arena
        .edit(note, "tag", Edit::Text("restored".into()))
        .unwrap();
    assert!(matches!(
        child(arena.root(), "type_ignores", 0).field("tag"),
        Some(Value::Text("restored"))
    ));
}

#[test]
fn field_projections_require_the_same_ordinal_and_layout() {
    for base in [
        Kind::PythonTypeParam,
        Kind::PythonTypeIgnore,
        Kind::PythonExcepthandler,
    ] {
        let name = if base == Kind::PythonTypeIgnore {
            "tag"
        } else {
            "name"
        };
        let (index, spec) = base.field_projection(name).unwrap();
        assert_eq!(spec.layout, Layout::Text);
        assert!(base.schema().fields.is_empty());
        for &kind in Kind::ALL {
            if kind != base && kind.is_a(base) {
                assert_eq!(kind.field_index(name), Some(index));
                assert_eq!(kind.schema().fields[index], spec);
            }
        }
    }
    assert!(
        Kind::PythonTypeParam
            .field_projection("default_value")
            .is_none()
    );
    assert!(Kind::PythonExpr.field_projection("value").is_none());
    assert!(Kind::Ast.field_projection("lineno").is_none());
    assert!(matches!(
        Kind::Dict.field_projection("keys").unwrap().1.layout,
        Layout::NullableNodes(Kind::PythonExpr)
    ));
    assert!(matches!(
        Kind::PythonArguments
            .field_projection("kw_defaults")
            .unwrap()
            .1
            .layout,
        Layout::NullableNodes(Kind::PythonExpr)
    ));
}
