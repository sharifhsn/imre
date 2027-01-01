//! Sealed pathlib operations retain concrete path storage and explicit UTF-8 I/O.

use super::calls::parameter;
use super::*;
use crate::ir::PathOperation;

mod glob;
mod samefile;
mod segments;
mod stat;

pub(super) fn operation(kind: PathOperation, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::Path(kind), args),
    }
}

pub(super) fn current_directory(bytes: bool) -> Expr {
    Expr {
        ty: if bytes { Type::Bytes } else { Type::Str },
        kind: ExprKind::Builtin(
            Builtin::process(ir::ProcessOperation::GetCwd { bytes }),
            vec![],
        ),
    }
}

fn joined(left: Expr, right: Expr) -> Expr {
    Expr {
        ty: left.ty,
        kind: ExprKind::Binary(Binary::Divide, Box::new(left), Box::new(right), None),
    }
}

/// An update mode has one access letter, one '+' and optionally 'b' or 't', in any order.
pub(super) fn is_update_mode(mode: &str) -> bool {
    let mode = mode.as_bytes();
    let expected_len = if mode.contains(&b't') || mode.contains(&b'b') {
        3
    } else {
        2
    };
    mode.len() == expected_len
        && mode.contains(&b'+')
        && mode.iter().any(|c| matches!(c, b'r' | b'w' | b'x' | b'a'))
}

pub(super) fn has_open_arguments(args: ast::Arguments<'_>) -> bool {
    let parameters = [
        "file",
        "mode",
        "buffering",
        "encoding",
        "errors",
        "newline",
        "closefd",
    ];
    !args.args().iter().any(ast::Expr::is_starred_expr)
        && parameters
            .get(args.args().len()..)
            .is_some_and(|available| {
                args.keywords().iter().all(|kw| {
                    kw.arg()
                        .as_deref()
                        .is_some_and(|name| available.contains(&name))
                })
            })
}

pub(super) fn file_open_mode(mode: &str) -> Option<(Type, Builtin)> {
    Some(match mode {
        "r" | "rt" | "tr" => (Type::TextIO, Builtin::TextOpen(0)),
        "w" | "wt" | "tw" => (Type::TextIO, Builtin::TextOpen(1)),
        "a" | "at" | "ta" => (Type::TextIO, Builtin::TextOpen(2)),
        "rb" => (Type::BinaryIO, Builtin::BinaryOpen(0)),
        "wb" => (Type::BinaryIO, Builtin::BinaryOpen(1)),
        "ab" => (Type::BinaryIO, Builtin::BinaryOpen(2)),
        "xb" => (Type::BinaryIO, Builtin::BinaryOpen(3)),
        _ => return None,
    })
}

impl Checker<'_> {
    /// Bind the source and options in Python evaluation order. Only a known
    /// mode proves a single result type. The other calls retain their tag so
    /// ordinary IO[Any] operations can select the actual read and write ABI.
    pub(super) fn buffered_open(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let supplied = &call.arguments();
        if !has_open_arguments(*supplied) {
            return Err(self.unsupported_builtin("open with unsupported arguments", &call));
        }
        let mode = match supplied.find_argument_value("mode", 1) {
            items0
                if let Some(ast::ExprKind::StringLiteral(s)) =
                    items0.map(|node| node.classify()) =>
            {
                Some(s.value().to_str())
            }
            None => Some("r"),
            _ => None,
        };
        let string = self.types.optional(Type::Str);
        let keyword = ParameterKind::KeywordOnly;
        let params = [
            parameter("file", Type::Unrepresented, None),
            parameter(
                "mode",
                Type::Str,
                Some(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str("r".into()),
                }),
            ),
            keyword.parameter("encoding", string, Some(Expr::absent(string))),
            keyword.parameter("errors", string, Some(Expr::absent(string))),
            keyword.parameter("newline", string, Some(Expr::absent(string))),
            keyword.parameter("closefd", Type::Bool, Some(Expr::boolean(true))),
        ];
        let mut args = self.arguments_with(call, &params, None, |checker, index, node| {
            if index != 0 {
                return checker.expr_expected(node, params[index].ty);
            }
            let value = checker.expr(node)?;
            let value = if mode.is_some() && supplied.keywords().is_empty() {
                checker.require_text_path(value)
            } else {
                value
            };
            let supported = |ty| matches!(ty, Type::Int | Type::Str | Type::Bytes | Type::Path);
            if supported(value.ty)
                || matches!(value.ty, Type::PurePath(_))
                || checker
                    .types
                    .members(value.ty)
                    .is_some_and(|arms| arms.into_iter().all(supported))
            {
                return Ok(value);
            }
            checker.path_text(value, &node)
        })?;
        // Retain the direct path for simple literal opens. The only removed
        // operands are a mode literal and inert default values.
        if let Some((ty, builtin)) = mode.and_then(file_open_mode)
            && !mode.is_some_and(|s| s.contains('t'))
            && let Some(path) = supplied.find_argument_value("file", 0)
            && matches!(
                args.values[0].ty,
                Type::Str | Type::Path | Type::PurePath(_)
            )
            && (supplied.keywords().is_empty()
                || (ty == Type::TextIO
                    && supplied.keywords().len() == 1
                    && supplied.keywords().at(0).arg().as_deref() == Some("encoding")
                    && matches!(supplied.keywords().at(0).value().classify(), ast::ExprKind::StringLiteral(s)
                        if is_utf8_codec(s.value().to_str()))))
        {
            let value = self.path_text(args.values.remove(0), &path)?;
            let mut values = vec![value];
            if !supplied.keywords().is_empty() {
                values.push(args.values.remove(1));
            }
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(builtin, values),
            });
        }
        let returns = match mode {
            Some(literal) if literal.contains('b') => Type::BinaryIO,
            Some(_) => Type::TextIO,
            None => self.types.io_union(),
        };
        Ok(self.ordered_builtin(Builtin::DynamicOpen, returns, args))
    }

    pub(super) fn make_directory(
        &mut self,
        call: ast::ExprCall<'_>,
        parents: bool,
    ) -> Result<Expr, String> {
        let params = [
            parameter(if parents { "name" } else { "path" }, Type::Str, None),
            parameter("mode", Type::Int, Some(Expr::integer(0o777))),
            parameter("exist_ok", Type::Bool, Some(Expr::boolean(false))),
        ];
        let params = &params[..if parents { 3 } else { 2 }];
        let args = self.arguments_with(call, params, None, |checker, index, node| {
            if index == 0 {
                checker.fspath_argument(node)
            } else {
                checker.expr_expected(node, params[index].ty)
            }
        })?;
        Ok(self.ordered_path_operation(PathOperation::MakeDirectory { parents }, Type::None, args))
    }

    /// Path-like values are exactly strings or native paths; no user protocol runs.
    pub(super) fn path_argument(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.expr(expression)?;
        self.path_text(value, &expression)
    }

    /// Preserve exact str/bytes values and unwrap the spelling of a native Path.
    pub(super) fn fspath_argument(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.expr(expression)?;
        self.fspath_value(value, expression)
    }

    pub(super) fn fspath_value(
        &self,
        value: Expr,
        expression: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        match value.ty {
            Type::Str | Type::Bytes => Ok(value),
            Type::Path | Type::PurePath(_) => {
                Ok(operation(PathOperation::Text, Type::Str, vec![value]))
            }
            _ => Err(error(
                self.source,
                &expression,
                "expected str, bytes or pathlib.Path",
            )),
        }
    }

    /// Check an optional text path when consuming it. Callers have no later
    /// side-effecting operands whose evaluation the TypeError could suppress.
    pub(super) fn require_text_path(&mut self, value: Expr) -> Expr {
        if self.types.payload(value.ty) != Some(Type::Str) {
            return value;
        }
        let mut scope = calls::ArgumentScope::default();
        let local = scope.hold(self, value);
        let absent = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
        };
        let missing = calls::type_error(
            Type::Str,
            vec![],
            "expected str, bytes or os.PathLike object, not NoneType".into(),
        );
        let present = Expr {
            ty: Type::Str,
            kind: ExprKind::Unwrap(Box::new(local)),
        };
        scope.finish(Expr {
            ty: Type::Str,
            kind: ExprKind::Conditional(Box::new(absent), Box::new(missing), Box::new(present)),
        })
    }

    /// Only native paths and the closed string/path pair can be
    /// displayed as text without invoking a user-defined method.
    pub(super) fn builtin_path_display(&self, ty: Type) -> bool {
        ty.is_path()
            || self
                .types
                .members(ty)
                .is_some_and(|items| items == [Type::Str, Type::Path])
    }

    /// Only display admits an absent path. Filesystem operations still
    /// require a present string or path.
    pub(super) fn printed_path(&self, ty: Type) -> bool {
        self.builtin_path_display(self.types.payload(ty).unwrap_or(ty))
    }

    pub(super) fn path_text(&self, value: Expr, node: &impl Ranged) -> Result<Expr, String> {
        match value.ty {
            Type::Str => Ok(value),
            Type::JsonRoot | Type::JsonValue => self.coerce(value, Type::Str, node),
            Type::Path | Type::PurePath(_) => {
                Ok(operation(PathOperation::Text, Type::Str, vec![value]))
            }
            ty if self.builtin_path_display(ty) => {
                Ok(operation(PathOperation::UnionText, Type::Str, vec![value]))
            }
            _ => Err(error(
                self.source,
                node,
                &format!(
                    "a filesystem path requires str or pathlib.Path, got {}",
                    self.type_name(value.ty)
                ),
            )),
        }
    }

    pub(super) fn directory_manager(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let value = self.temporary_directory(call)?;
        let source = value.ty;
        let domain = self.types.union(&[Type::Str, Type::Path]).unwrap();
        let value = self.coerce(value, self.types.optional(domain), &call)?;
        Ok(operation(
            PathOperation::ContextNew,
            self.types.directory_context(source),
            vec![value],
        ))
    }

    pub(super) fn path_class_directory(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
    ) -> Result<Expr, String> {
        self.arguments(call, &[], None)?;
        let mut scope = calls::ArgumentScope::default();
        let text = if name == "cwd" {
            current_directory(false)
        } else {
            // Share the env/account lookup with os.path.expanduser. The
            // pathlib class method reports an unresolved home explicitly.
            let tilde = unpacking::string("~");
            let home = scope.hold(
                self,
                Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(
                        Builtin::PosixPath(ir::PosixPathOperation::ExpandUser),
                        vec![tilde.clone()],
                    ),
                },
            );
            let missing = Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(vec![home.clone(), tilde], vec![CmpOp::Eq]),
            };
            let failure = Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind: exception_kind("RuntimeError").unwrap(),
                    message: Some(Box::new(unpacking::string(
                        "Could not determine home directory.",
                    ))),
                },
            };
            scope.body.push(Statement::If(
                missing,
                vec![Statement::raise(failure)],
                vec![],
            ));
            home
        };
        Ok(scope.finish(operation(PathOperation::New, Type::Path, vec![text])))
    }

    pub(super) fn path_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        ty: Type,
    ) -> Result<Expr, String> {
        self.path_segments(call, ty, None)
    }

    pub(super) fn system_path_call(
        &mut self,
        intrinsic: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        self.reject_builtin_keywords(call)?;
        let args = call.arguments().args();
        match (intrinsic, args) {
            (Intrinsic::GetSysconfigPath, items0)
                if let Some([ast::ExprKind::StringLiteral(name)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                    && name.value().to_str() == "scripts" =>
            {
                Ok(operation(PathOperation::Scripts, Type::Str, Vec::new()))
            }
            (Intrinsic::OsPathExists, items0) if let Some([arg]) = items0.as_array() => {
                let value = self.expr(arg)?;
                if value.ty == Type::Unrepresented {
                    return Err(self.unsupported_call(call));
                }
                if matches!(
                    value.ty,
                    Type::Bytes | Type::Int | Type::Union(_) | Type::Optional(_) | Type::None
                ) {
                    return self.filename_test(value, arg, ir::FdOperation::PathExists);
                }
                Ok(operation(
                    PathOperation::OsExists,
                    Type::Bool,
                    vec![self.path_text(value, &arg)?],
                ))
            }
            _ => Err(error(
                self.source,
                &call,
                "supported path calls are sysconfig.get_path('scripts') and os.path.exists(path)",
            )),
        }
    }

    /// Both operands are evaluated in source order, including reflected str / Path.
    pub(super) fn path_join(
        &self,
        left: Expr,
        right: Expr,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        let left = if left.ty.is_path() {
            left
        } else {
            let first = self.path_text(left, node)?;
            if let Type::PurePath(flavor) = right.ty {
                joined(
                    operation(PathOperation::PureNew(flavor), right.ty, vec![]),
                    first,
                )
            } else {
                operation(PathOperation::New, Type::Path, vec![first])
            }
        };
        let right = if right.ty.is_path() {
            right
        } else {
            self.path_text(right, node)?
        };
        Ok(joined(left, right))
    }

    pub(super) fn path_attribute(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let (kind, ty) = match attribute.attr().as_str() {
            "info" if receiver.ty == Type::Path => (PathOperation::Info, Type::PathInfo),
            "name" => (PathOperation::Name, Type::Str),
            "stem" => (PathOperation::Stem, Type::Str),
            "suffix" => (PathOperation::Suffix, Type::Str),
            "suffixes" => (PathOperation::Suffixes, self.types.list(Type::Str)),
            "parts" => (PathOperation::Parts, self.types.var_tuple(Type::Str)),
            // Do not expose the immutable tuple as pathlib's view. This
            // projection is valid only when iteration consumes it directly.
            "parents" if self.iterator_source == Some(attribute.range()) => {
                (PathOperation::Parents, self.types.var_tuple(receiver.ty))
            }
            "parent" => (PathOperation::Parent, receiver.ty),
            "drive" => (PathOperation::Drive, Type::Str),
            "root" => (PathOperation::Root, Type::Str),
            "anchor" => (PathOperation::Anchor, Type::Str),
            _ => {
                return Err(error(
                    self.source,
                    &attribute,
                    "unsupported native path attribute",
                ));
            }
        };
        let value = operation(kind, ty, vec![receiver]);

        Ok(value)
    }

    /// CPython's tuple contains integral seconds, while its time attributes use the subsecond stat data.
    pub(super) fn stat_result_attribute(
        &self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        declaration: &crate::types::NamedTuple,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if name == "__match_args__" {
            // The three indexed timestamps are unnamed in CPython's struct sequence.
            let positional = crate::types::NamedTuple {
                name: declaration.name.clone(),
                fields: declaration.fields[..7].to_vec(),
            };
            return self.namedtuple_instance_attribute(attribute, receiver, &positional);
        }
        let times = ["st_atime", "st_mtime", "st_ctime", "st_birthtime"];
        if let Some(index) = times.iter().position(|field| *field == name) {
            return Ok(operation(
                PathOperation::StatTime(index as u32),
                Type::Float,
                vec![receiver],
            ));
        }
        let fields = [
            "st_atime_ns",
            "st_mtime_ns",
            "st_ctime_ns",
            "st_blksize",
            "st_blocks",
            "st_rdev",
            "st_flags",
            "st_gen",
            "st_birthtime_ns",
            "n_fields",
            "n_sequence_fields",
            "n_unnamed_fields",
        ];
        if let Some(index) = fields.iter().position(|field| *field == name) {
            return Ok(operation(
                PathOperation::StatExtraInt(index as u32),
                Type::Int,
                vec![receiver],
            ));
        }
        self.namedtuple_instance_attribute(attribute, receiver, declaration)
    }

    pub(super) fn path_method(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if receiver.ty == Type::Path && name == "touch" {
            return Err(self.unsupported_call(call));
        }
        if receiver.ty == Type::Path && name == "samefile" {
            return self.path_samefile(receiver, call);
        }
        if receiver.ty == Type::Path && matches!(name, "stat" | "lstat") {
            return self.path_stat(receiver, name, call);
        }
        if matches!(receiver.ty, Type::Path | Type::PathInfo) {
            let info = receiver.ty == Type::PathInfo;
            use ir::PathQuery;
            let query = match name {
                "exists" => Some(PathQuery::Exists),
                "is_dir" => Some(PathQuery::Directory),
                "is_file" => Some(PathQuery::File),
                "is_symlink" => Some(PathQuery::Symlink),
                "is_fifo" if !info => Some(PathQuery::Fifo),
                "is_socket" if !info => Some(PathQuery::Socket),
                "is_block_device" if !info => Some(PathQuery::BlockDevice),
                "is_char_device" if !info => Some(PathQuery::CharDevice),
                _ => None,
            };
            if let Some(query) = query {
                let kind = PathOperation::Query(query);
                if !call.arguments().is_empty()
                    && matches!(
                        query,
                        PathQuery::Exists | PathQuery::Directory | PathQuery::File
                    )
                {
                    let param = ParameterKind::KeywordOnly.parameter(
                        "follow_symlinks",
                        Type::Bool,
                        Some(Expr::boolean(true)),
                    );
                    let args = self.arguments_with(
                        call,
                        &[param],
                        Some(receiver),
                        |checker, _, value| {
                            let value = checker.expr(value)?;
                            Ok(checker.truth_value(value))
                        },
                    )?;
                    return Ok(self.ordered_path_operation(kind, Type::Bool, args));
                }
                if !call.arguments().args().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        &format!("{name} requires no positional arguments"),
                    ));
                }
                self.reject_builtin_keywords(call)?;
                let value = operation(kind, Type::Bool, vec![receiver]);

                return Ok(value);
            }
            if info {
                return Err(error(self.source, &call, "unsupported Path.info method"));
            }
        }
        if matches!(name, "relative_to" | "is_relative_to") {
            let ty = receiver.ty;
            let (op, result) = if name == "relative_to" {
                (PathOperation::RelativeTo, ty)
            } else {
                (PathOperation::IsRelativeTo, Type::Bool)
            };
            if call.arguments().args().is_empty()
                && call.arguments().keywords().iter().all(|kw| {
                    name == "relative_to"
                        && kw.arg().as_ref().is_some_and(|a| a.as_str() == "walk_up")
                })
            {
                let mut values = vec![receiver];
                for kw in call.arguments().keywords() {
                    values.push(self.expr(kw.value())?);
                }
                self.graph
                    .checked_missing_argument(self.module, call.range());
                return Ok(calls::type_error(
                    result,
                    values,
                    format!("PurePath.{name}() missing 1 required positional argument: 'other'"),
                ));
            }
            let mut params = vec![parameter("other", Type::Str, None)];
            if name == "relative_to" {
                params.push(ParameterKind::KeywordOnly.parameter(
                    "walk_up",
                    Type::Bool,
                    Some(Expr::boolean(false)),
                ));
            }
            return self.path_method_with_operand(call, receiver, &params, op, result);
        }
        if matches!(name, "match" | "full_match") {
            let full = name == "full_match";
            let optional_bool = self.types.optional(Type::Bool);
            let default = self.coerce(Expr::none(), optional_bool, &call)?;
            let params = [
                parameter(
                    if full { "pattern" } else { "path_pattern" },
                    Type::Str,
                    None,
                ),
                ParameterKind::KeywordOnly.parameter(
                    "case_sensitive",
                    optional_bool,
                    Some(default),
                ),
            ];
            return self.path_method_with_operand(
                call,
                receiver,
                &params,
                PathOperation::Match { full },
                Type::Bool,
            );
        }
        if matches!(name, "joinpath" | "with_segments") {
            return self.path_segments(call, receiver.ty, Some((receiver, name == "joinpath")));
        }
        if matches!(receiver.ty, Type::PurePath(_))
            && !matches!(
                name,
                "as_posix" | "is_absolute" | "with_name" | "with_stem" | "with_suffix"
            )
        {
            return Err(error(
                self.source,
                &call,
                "unsupported native PurePath method",
            ));
        }
        if matches!(name, "read_text" | "write_text" | "write_bytes") {
            return self.path_io(receiver, attribute, call);
        }
        if name == "open" {
            if let Some(ast::ExprKind::StringLiteral(mode)) = call
                .arguments()
                .find_argument_value("mode", 0)
                .map(|node| node.classify())
                && is_update_mode(mode.value().to_str())
            {
                // The Python stream owns the shared read/write cursor and its context manager.
                return Err(self.unsupported_call(call));
            }
            return self.path_open(receiver, call);
        }
        if matches!(
            name,
            "mkdir"
                | "unlink"
                | "replace"
                | "resolve"
                | "with_name"
                | "with_stem"
                | "with_suffix"
                | "symlink_to"
                | "hardlink_to"
        ) {
            return self.path_call(receiver, attribute, call);
        }
        if matches!(name, "iterdir" | "glob" | "rglob" | "walk") {
            return self.path_iterator(receiver, call, name);
        }
        let (kind, ty, arity) = match name {
            "absolute" => (PathOperation::Absolute, Type::Path, 0),
            "expanduser" => (PathOperation::ExpandUser, Type::Path, 0),
            "as_posix" => (PathOperation::AsPosix, Type::Str, 0),
            "is_absolute" => (PathOperation::IsAbsolute, Type::Bool, 0),
            "read_bytes" => (PathOperation::ReadBytes, Type::Bytes, 0),
            "readlink" => (PathOperation::Readlink, Type::Path, 0),
            "rmdir" => (PathOperation::Rmdir, Type::None, 0),
            _ => return Err(error(self.source, &call, "unsupported native Path method")),
        };
        if call.arguments().args().len() != arity {
            return Err(error(
                self.source,
                &call,
                &format!("Path.{name} requires {arity} positional arguments"),
            ));
        }
        self.reject_builtin_keywords(call)?;
        Ok(operation(kind, ty, vec![receiver]))
    }

    /// Keep all arguments alive in source order. Path.write_text and write_bytes
    /// validate their data before opening the file, even when other options are invalid.
    fn path_io(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let name = attribute.attr().as_str();
        let write = name != "read_text";
        let binary = name == "write_bytes";
        let expected = if binary { Type::Bytes } else { Type::Str };
        let mut params = Vec::new();
        if write {
            params.push(parameter("data", expected, None));
        }
        if !binary && !call.arguments().is_empty() {
            let optional = self.types.optional(Type::Str);
            let absent = Expr::absent(optional);
            for key in ["encoding", "errors", "newline"] {
                params.push(parameter(key, optional, Some(absent.clone())));
            }
        }
        let mut arguments =
            self.arguments_with(call, &params, Some(receiver), |checker, index, value| {
                if write && index == 0 {
                    let data = checker.expr(value)?;
                    let ty = data.ty;
                    if matches!(ty, Type::StrLiteral(_)) {
                        return checker.coerce(data, Type::Str, &value);
                    }
                    if matches!(ty, Type::Optional(_) | Type::Union(_) | Type::None) {
                        let union = checker.types.union(&[Type::Str, Type::Bytes]).unwrap();
                        let payload = checker.types.payload(ty).unwrap_or(ty);
                        if !matches!(
                            payload,
                            Type::None | Type::Str | Type::Bytes | Type::StrLiteral(_)
                        ) && payload != union
                        {
                            return Err(error(
                                checker.source,
                                &value,
                                "narrow the Path write data to a concrete type",
                            ));
                        }
                        return checker.coerce(data, checker.types.optional(union), &value);
                    }
                    Ok(data)
                } else {
                    checker.expr_expected(value, params[index].ty)
                }
            })?;
        let data = write.then(|| arguments.values[arguments.order[1]].ty);
        let kind = if data.is_some_and(|ty| self.types.payload(ty).is_some()) {
            PathOperation::WriteUnion { binary }
        } else if let Some(actual) = data.filter(|ty| *ty != expected) {
            let name = match actual {
                Type::List(_) | Type::ListInt => "list".to_owned(),
                Type::Tuple(_) => "tuple".to_owned(),
                Type::Dict(_) => "dict".to_owned(),
                Type::Set(_) => "set".to_owned(),
                Type::Class(id) => self.classes.declarations.definitions[id].name.clone(),
                Type::StrEnum(_) => {
                    return Err(error(
                        self.source,
                        &call,
                        "use str(member) or member.value for Path text I/O",
                    ));
                }
                _ => self.type_name(actual),
            };
            let message = if binary {
                format!("memoryview: a bytes-like object is required, not '{name}'")
            } else {
                format!("data must be str, not {name}")
            };
            arguments.order.push(arguments.values.len());
            arguments.values.push(unpacking::string(&message));
            PathOperation::WriteTypeError
        } else if binary {
            PathOperation::WriteBytes
        } else if write {
            PathOperation::WriteText
        } else {
            PathOperation::ReadText
        };
        if !write && arguments.order.is_sorted() {
            // The native reader fills its trailing options. An override sees the written call.
            arguments.values.truncate(1 + call.arguments().len());
            let value = operation(kind, Type::Str, arguments.values);

            return Ok(value);
        }
        Ok(self.ordered_path_operation(kind, if write { Type::Int } else { Type::Str }, arguments))
    }

    /// Method arguments retain source evaluation order even when keywords bind
    /// a different ABI position. Every operand stays rooted through the syscall.
    fn path_call(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        let (kind, returns, params) = match name {
            "mkdir" => (
                PathOperation::Mkdir,
                Type::None,
                vec![
                    parameter("mode", Type::Int, Some(Expr::integer(511))),
                    parameter("parents", Type::Bool, Some(Expr::boolean(false))),
                    parameter("exist_ok", Type::Bool, Some(Expr::boolean(false))),
                ],
            ),
            "unlink" => (
                PathOperation::Unlink,
                Type::None,
                vec![parameter(
                    "missing_ok",
                    Type::Bool,
                    Some(Expr::boolean(false)),
                )],
            ),
            "replace" => (
                PathOperation::Replace,
                Type::Path,
                vec![parameter("target", Type::Str, None)],
            ),
            "symlink_to" => (
                PathOperation::Link(ir::PathLink::Symlink),
                Type::None,
                vec![
                    parameter("target", Type::Str, None),
                    parameter(
                        "target_is_directory",
                        Type::Bool,
                        Some(Expr::boolean(false)),
                    ),
                ],
            ),
            "hardlink_to" => (
                PathOperation::Link(ir::PathLink::Hardlink),
                Type::None,
                vec![parameter("target", Type::Str, None)],
            ),
            "resolve" if call.arguments().is_empty() => {
                let value = operation(PathOperation::Resolve, Type::Path, vec![receiver]);

                return Ok(value);
            }
            "resolve" => (
                PathOperation::Resolve,
                Type::Path,
                vec![parameter("strict", Type::Bool, Some(Expr::boolean(false)))],
            ),
            "with_name" => (
                PathOperation::WithName,
                receiver.ty,
                vec![parameter("name", self.types.optional(Type::Str), None)],
            ),
            "with_stem" => (
                PathOperation::WithStem,
                receiver.ty,
                vec![parameter("stem", self.types.optional(Type::Str), None)],
            ),
            "with_suffix" => (
                PathOperation::WithSuffix,
                receiver.ty,
                vec![parameter("suffix", self.types.optional(Type::Str), None)],
            ),
            _ => unreachable!("only path methods with parameters have this signature"),
        };
        let arguments =
            self.arguments_with(call, &params, Some(receiver), |checker, index, value| {
                if matches!(name, "symlink_to" | "hardlink_to") {
                    checker.expr(value)
                } else if name == "replace" {
                    checker.path_argument(value)
                } else {
                    checker.expr_expected(value, params[index].ty)
                }
            })?;
        if let PathOperation::Link(link) = kind {
            // The Python method receives every expression before os.link/os.symlink
            // asks for a filename or the truth of target_is_directory.
            let (mut scope, mut args) = self.held_path_arguments(arguments);
            let symlink = matches!(link, ir::PathLink::Symlink);
            let operation_name = if symlink { "symlink" } else { "link" };
            let source =
                self.syscall_fspath(args[1].clone(), call.func(), operation_name, "src")?;
            args[1] = scope.hold(self, source);
            if symlink {
                let flag = args.pop().unwrap();
                if flag.ty != Type::Bool {
                    scope.hold(
                        self,
                        operation(
                            PathOperation::Link(ir::PathLink::CheckSymlink),
                            Type::None,
                            args.clone(),
                        ),
                    );
                    let flag = self.truth_value(flag);
                    scope.hold(self, flag);
                }
            }
            return Ok(scope.finish(operation(kind, returns, args)));
        }
        Ok(self.ordered_path_operation(kind, returns, arguments))
    }

    /// Select the existing stream ABI statically so file operations and context
    /// manager cleanup use exactly the same typed handle as builtin `open`.
    fn path_open(&mut self, receiver: Expr, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if call.arguments().args().len() > 1 {
            return Err(error(
                self.source,
                &call,
                "Path.open accepts one positional mode",
            ));
        }
        let mut mode = call.arguments().args().first();
        let mut encoding = None;
        let mut errors = None;
        let mut newline = None;
        for keyword in call.arguments().keywords() {
            match keyword.arg().as_ref().map(|arg| arg.as_str()) {
                Some("mode") if mode.is_none() => mode = Some(keyword.value()),
                Some("encoding") if encoding.is_none() => encoding = Some(keyword),
                Some("errors") if errors.is_none() => errors = Some(keyword),
                Some("newline") if newline.is_none() => newline = Some(keyword.value()),
                _ => {
                    return Err(error(
                        self.source,
                        &keyword,
                        "unexpected or repeated Path.open argument",
                    ));
                }
            }
        }
        let mode = match mode {
            None => "r",
            items0
                if let Some(ast::ExprKind::StringLiteral(mode)) =
                    items0.map(|node| node.classify()) =>
            {
                check_string(mode, self.source)?;
                mode.value().to_str()
            }
            Some(mode) => {
                return Err(error(
                    self.source,
                    &mode,
                    "Path.open requires a literal mode",
                ));
            }
        };
        // A read/write stream needs the buffered update implementation used by io.open.
        let (ty, mut builtin) = match mode {
            "br" => file_open_mode("rb"),
            "bw" => file_open_mode("wb"),
            "ba" => file_open_mode("ab"),
            "bx" => file_open_mode("xb"),
            "x" | "xt" | "tx" => Some((Type::TextIO, Builtin::TextOpen(3))),
            _ => file_open_mode(mode),
        }
        .ok_or_else(|| error(self.source, &call, "unsupported native Path.open mode"))?;
        if matches!(builtin, Builtin::TextOpen(1..=3)) {
            let optional = self.types.optional(Type::Str);
            let absent = Expr::absent(optional);
            let mut params = vec![parameter("mode", Type::Str, Some(unpacking::string("r")))];
            for name in ["encoding", "errors", "newline"] {
                params.push(parameter(name, optional, Some(absent.clone())));
            }
            let args = self.arguments(call, &params, Some(receiver))?;
            return Ok(self.ordered_path_operation(
                PathOperation::OpenTextOutput,
                Type::TextIO,
                args,
            ));
        }
        if let Some(errors) = errors {
            return Err(error(
                self.source,
                &errors,
                "Path.open error handlers require a text output mode",
            ));
        }
        if let Some(encoding) = encoding {
            if ty == Type::BinaryIO {
                return Err(error(
                    self.source,
                    &encoding,
                    "binary Path.open does not accept an encoding",
                ));
            }
            self.utf8_encoding_keyword(encoding, is_utf8_codec)?;
        }
        let path = operation(PathOperation::Text, Type::Str, vec![receiver]);
        let mut args = vec![path];
        if let Some(encoding) = encoding {
            args.push(self.expr(encoding.value())?);
        }
        if let Some(newline) = newline {
            builtin = self.text_newline(newline, builtin)?;
        }
        // The stream exposes the original spelling through repr even
        // after close. Use the same retained mode as builtin open().
        if matches!(mode, "rt" | "tr") {
            let optional = self.types.optional(Type::Str);
            let absent = Expr::absent(optional);
            let encoding = if args.len() > 1 {
                self.coerce(args.pop().unwrap(), optional, &call)?
            } else {
                absent.clone()
            };
            let newline = if let Some(value) = newline {
                self.expr_expected(value, optional)?
            } else {
                absent.clone()
            };
            args.extend([
                unpacking::string(mode),
                encoding,
                absent,
                newline,
                Expr::boolean(true),
            ]);
            builtin = Builtin::DynamicOpen;
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        })
    }

    /// Lower literal binary update modes with an optional directory. The bundled
    /// function opens the stream for other modes and constructor options.
    pub(super) fn temporary_file(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if call.arguments().args().len() > 1
            || call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
            || call.arguments().keywords().iter().any(|keyword| {
                matches!(
                    keyword.arg().as_deref(),
                    None | Some(
                        "buffering" | "encoding" | "newline" | "suffix" | "prefix" | "errors"
                    )
                )
            })
        {
            return Err(self.unsupported_builtin("tempfile.TemporaryFile", &call));
        }
        let directory = self.types.optional(Type::Str);
        let mut params = [
            parameter("mode", Type::Str, Some(unpacking::string("w+b"))),
            parameter("dir", directory, Some(Expr::absent(directory))),
        ];
        params[1].kind = ParameterKind::KeywordOnly;
        let args = self.arguments_with(call, &params, None, |checker, index, value| {
            if index == 1 {
                return checker.optional_path_argument(value);
            }
            if !matches!(value.classify(), ast::ExprKind::StringLiteral(lit) if matches!(lit.value().to_str(), "w+b" | "wb+")) {
                return Err(checker.unsupported_builtin("tempfile.TemporaryFile", &call));
            }
            checker.expr_expected(value, Type::Str)
        })?;
        Ok(self.ordered_path_operation(PathOperation::TemporaryFile, Type::BinaryIO, args))
    }

    /// Lower the keyword-only path fast path. The bundled class owns argument
    /// binding and cleanup policy for the full constructor.
    pub(super) fn temporary_directory(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if !call.arguments().args().is_empty()
            || call.arguments().keywords().iter().any(|keyword| {
                matches!(
                    keyword.arg().as_deref(),
                    None | Some("ignore_cleanup_errors" | "delete")
                )
            })
        {
            return Err(self.unsupported_builtin("tempfile.TemporaryDirectory", &call));
        }
        let directory = self.types.optional(Type::Str);
        let mut params = vec![
            parameter("dir", directory, Some(Expr::absent(directory))),
            parameter(
                "prefix",
                Type::Str,
                Some(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str("tmp".to_owned()),
                }),
            ),
            parameter(
                "suffix",
                Type::Str,
                Some(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str(String::new()),
                }),
            ),
        ];
        for param in &mut params {
            param.kind = ParameterKind::KeywordOnly;
        }
        let arguments = self.arguments_with(call, &params, None, |checker, index, value| {
            if index == 0 {
                checker.optional_path_argument(value)
            } else {
                checker.expr_expected(value, params[index].ty)
            }
        })?;
        Ok(self.ordered_path_operation(PathOperation::TemporaryDirectory, Type::Str, arguments))
    }

    fn path_method_with_operand(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        params: &[calls::Parameter],
        op: PathOperation,
        result: Type,
    ) -> Result<Expr, String> {
        let arguments =
            self.arguments_with(call, params, Some(receiver), |checker, index, value| {
                if index == 0 {
                    checker.expr(value)
                } else {
                    checker.expr_expected(value, params[index].ty)
                }
            })?;
        // pathlib evaluates every argument before inspecting the operand's path protocol.
        let (scope, args) = self.held_path_arguments(arguments);
        let at = call
            .arguments()
            .find_argument_value(&params[0].name, 0)
            .unwrap();
        Ok(scope.finish(self.path_operand_operation(op, result, &args, args[1].clone(), at)?))
    }

    fn path_operand_operation(
        &mut self,
        op: PathOperation,
        result: Type,
        args: &[Expr],
        other: Expr,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if let Some(selected) = self.map_path_protocol_arms(&other, at, |checker, arm| {
            checker.path_operand_operation(op, result, args, arm, at)
        })? {
            return Ok(selected);
        }
        let mut args = args.to_vec();
        args[1] = if other.ty.is_path() {
            other
        } else {
            let declarations = self.classes.declarations;
            if let Type::Class(id) = other.ty
                && declarations.concrete_layouts(id).any(|layout| {
                    let class = &declarations.definitions[layout];
                    class.attribute_delegate.is_some()
                        || self.classes.methods[layout].contains_key("__getattr__")
                        || self.classes.methods[layout].contains_key("__getattribute__")
                        || class
                            .fields
                            .iter()
                            .any(|field| field.name == "with_segments")
                        || std::iter::once(&layout).chain(&class.bases).any(|&base| {
                            inspect::class_has_name(
                                &declarations.definitions[base],
                                "with_segments",
                            )
                        })
                })
            {
                // pathlib keeps objects with with_segments as-is, even if they also define __fspath__.
                return Err(error(
                    self.source,
                    &at,
                    "custom with_segments is unsupported. Use pathlib.Path without overriding with_segments",
                ));
            }
            let ty = args[0].ty;
            let text = match other.ty {
                Type::Class(_)
                | Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes
                | Type::None
                | Type::Int
                | Type::Float
                | Type::Bool => self.constructor_part(other, at, ty)?,
                _ => self.path_text(other, &at)?,
            };
            if matches!(op, PathOperation::Match { .. }) {
                // The text matcher parses a spelling in the receiver's flavour.
                text
            } else if let Type::PurePath(flavor) = ty {
                let base = operation(PathOperation::PureNew(flavor), ty, vec![]);
                joined(base, text)
            } else {
                operation(PathOperation::New, Type::Path, vec![text])
            }
        };
        Ok(operation(op, result, args))
    }

    fn held_path_arguments(
        &mut self,
        arguments: ir::CallArgs,
    ) -> (calls::ArgumentScope, Vec<Expr>) {
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = arguments
            .values
            .into_iter()
            .map(|v| {
                if ir::omitted(&v) || matches!(v.kind, ExprKind::Bool(_)) {
                    v
                } else {
                    scope.hold(self, v)
                }
            })
            .collect();
        let args = arguments
            .order
            .into_iter()
            .map(|i| values[i].clone())
            .collect();
        (scope, args)
    }

    fn ordered_path_operation(
        &mut self,
        kind: PathOperation,
        returns: Type,
        arguments: ir::CallArgs,
    ) -> Expr {
        self.ordered_builtin(Builtin::Path(kind), returns, arguments)
    }

    pub(super) fn os_listdir(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let arg = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                None
            }
            (items0, items1)
                if let Some([path]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Some(path)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("path") =>
            {
                Some(kw.value())
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "os.listdir accepts one optional path",
                ));
            }
        };
        let path = if let Some(arg) = arg {
            let value = self.expr(arg)?;
            // CPython prefers __index__ to __fspath__ for this API. Inspect
            // source methods even when reachable checking hasn't lowered them.
            let supported = match value.ty {
                Type::Class(id) => self
                    .classes
                    .declarations
                    .concrete_layouts(id)
                    .all(|layout| {
                        self.classes.source_method(layout, "__index__").is_none()
                            && self.classes.source_method(layout, "__fspath__").is_some()
                    }),
                ty => matches!(
                    ty,
                    Type::None
                        | Type::Str
                        | Type::Bytes
                        | Type::Path
                        | Type::PurePath(_)
                        | Type::StrLiteral(_)
                        | Type::StrEnum(_)
                ),
            };
            if !supported {
                return Err(error(
                    self.source,
                    &arg,
                    "os.listdir requires a fixed text or bytes path, or None. File descriptors are unsupported",
                ));
            }
            self.graph.checked_overload(self.module, call.range());
            if value.ty == Type::None {
                value
            } else {
                self.syscall_fspath(value, arg, "listdir", "path")?
            }
        } else {
            Expr::none()
        };
        let element = match path.ty {
            Type::Str | Type::None => Type::Str,
            Type::Bytes => Type::Bytes,
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "os.listdir requires a fixed str or bytes path result",
                ));
            }
        };
        Ok(operation(
            PathOperation::ListDir,
            self.types.list(element),
            vec![path],
        ))
    }

    pub(super) fn os_walk(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [
            parameter("top", Type::Str, None),
            parameter("topdown", Type::Bool, Some(Expr::boolean(true))),
            parameter("onerror", Type::None, Some(Expr::none())),
            parameter("followlinks", Type::Bool, Some(Expr::boolean(false))),
        ];
        let args = self.arguments_with(call, &params, None, |checker, index, arg| {
            if index == 0 {
                checker.path_argument(arg)
            } else if index == 2 && !matches!(arg.classify(), ast::ExprKind::NoneLiteral(_)) {
                Err(error(checker.source, &arg, "os.walk requires onerror=None"))
            } else {
                checker.expr_expected(arg, params[index].ty)
            }
        })?;
        let names = self.types.list(Type::Str);
        let row = self.types.tuple(vec![Type::Str, names, names]);
        Ok(self.ordered_path_operation(PathOperation::Walk, self.types.cursor(row), args))
    }

    /// Construct the iterator at the call site. Globs bind and validate their pattern
    /// now, but defer every directory scan until the consumer first requests a path.
    fn path_iterator(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
        name: &str,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if name == "iterdir" {
            self.reject_builtin_keywords(call)?;
            if !call.arguments().args().is_empty() {
                return Err(error(self.source, &call, "Path.iterdir takes no arguments"));
            }
            return Ok(operation(
                PathOperation::Iterdir,
                self.types.cursor(Type::Path),
                vec![receiver],
            ));
        }
        if name == "walk" {
            let none = Expr::none();
            let params = [
                parameter("top_down", Type::Bool, Some(Expr::boolean(true))),
                parameter("on_error", Type::None, Some(none)),
                parameter("follow_symlinks", Type::Bool, Some(Expr::boolean(false))),
            ];
            let args = self.arguments(call, &params, Some(receiver))?;
            let names = self.types.list(Type::Str);
            let row = self.types.tuple(vec![Type::Path, names, names]);
            return Ok(self.ordered_path_operation(
                PathOperation::Walk,
                self.types.cursor(row),
                args,
            ));
        }
        let optional = self.types.optional(Type::Bool);
        let default = self.coerce(Expr::none(), optional, &call)?;
        let params = [
            parameter("pattern", Type::Str, None),
            ParameterKind::KeywordOnly.parameter("case_sensitive", optional, Some(default)),
            ParameterKind::KeywordOnly.parameter(
                "recurse_symlinks",
                Type::Bool,
                Some(Expr::boolean(false)),
            ),
        ];
        let args = self.arguments_with(call, &params, Some(receiver), |checker, i, value| {
            if i == 0 {
                checker.expr(value)
            } else {
                checker.expr_expected(value, params[i].ty)
            }
        })?;
        let (scope, args) = self.held_path_arguments(args);
        let pattern = call.arguments().find_argument_value("pattern", 0).unwrap();
        Ok(scope.finish(self.glob_pattern(&args, args[1].clone(), name == "rglob", pattern)?))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_default_glob_options_skip_regex_construction() {
        let source = r#"
from pathlib import Path
def scan(pattern: str, follow: bool):
    root = Path(".")
    print(len(list(root.glob(pattern))))
    print(len(list(root.rglob(pattern, case_sensitive=None, recurse_symlinks=False))))
    print(len(list(root.glob(pattern, case_sensitive=False))))
    print(len(list(root.rglob(pattern, recurse_symlinks=follow))))
scan("*", input() == "yes")
"#;
        let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_path_glob_default(").count(), 2);
        assert_eq!(llvm.matches("call ptr @imre_path_glob(").count(), 2);
    }
}
