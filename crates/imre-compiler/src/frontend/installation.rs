//! Installation metadata is fixed for the duration of a Python invocation.

use super::*;
use imre_ast::layout::PATH_NAMES;
use std::path::Path;

fn path_string(path: &Path, source: &phase::Source, node: &impl Ranged) -> Result<Expr> {
    path.to_str()
        .map(unpacking::string)
        .ok_or_else(|| error(source, node, "installation paths must be valid UTF-8"))
}

impl Checker<'_> {
    pub(super) fn installation_path(&self, symbol: Intrinsic, node: &impl Ranged) -> Result<Expr> {
        let Some(layout) = &self.graph.python_layout else {
            return Err(self.unsupported_builtin("interpreter installation paths", node));
        };
        let path = match symbol {
            Intrinsic::SysBaseExecutable => &layout.base_executable,
            Intrinsic::SysPrefix => &layout.prefix,
            Intrinsic::SysBasePrefix => &layout.base_prefix,
            _ => unreachable!(),
        };
        path_string(path, self.source, node)
    }

    pub(super) fn installation_call(
        &self,
        symbol: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr> {
        calls::reject_unpacking(call, self.source)?;
        let layout = self.graph.python_layout.as_ref().unwrap();
        let arguments = &call.arguments();
        let literal =
            |arg: ast::Expr<'_>| error(self.source, &arg, "sysconfig requires literal arguments");
        if symbol == Intrinsic::GetSitePackages {
            if !arguments.is_empty() {
                return Err(self.unsupported_call(call));
            }
            let (flags, _) = self.graph.command_startup.as_ref().unwrap();
            let sites = layout
                .site_packages(!flags.no_site)
                .map(|path| path_string(&path, self.source, &call))
                .collect::<Result<_>>()?;
            return Ok(Expr {
                ty: self.types.list(Type::Str),
                kind: ExprKind::List(sites),
            });
        }
        let name = if symbol == Intrinsic::GetSysconfigPaths {
            None
        } else {
            let Some(ast::ExprKind::StringLiteral(name)) = arguments
                .find_argument_value("name", 0)
                .map(|node| node.classify())
            else {
                return Err(error(
                    self.source,
                    &call,
                    "sysconfig requires a literal name",
                ));
            };
            Some(name.value().to_str())
        };
        if symbol == Intrinsic::GetSysconfigVar {
            if arguments.len() != 1 {
                return Err(self.unsupported_call(call));
            }
            return match name.unwrap() {
                "base" | "platbase" => path_string(&layout.prefix, self.source, &call),
                "prefix" | "exec_prefix" | "installed_base" | "installed_platbase" => {
                    path_string(&layout.base_prefix, self.source, &call)
                }
                "py_version_short" => Ok(unpacking::string(layout.version.clone())),
                "EXT_SUFFIX" => Ok(unpacking::string(format!(
                    ".{}",
                    imre_ast::NATIVE_ARCHIVE_EXTENSIONS[0]
                ))),
                "Py_GIL_DISABLED" | "Py_DEBUG" => Ok(Expr::integer(0)),
                // Imre has no Makefile or pyconfig.h supplying additional variables.
                _ => Ok(Expr::none()),
            };
        }

        let start = usize::from(name.is_some());
        let scheme = arguments.find_argument_value("scheme", start);
        let vars = arguments.find_argument_value("vars", start + 1);
        let expand = arguments.find_argument_value("expand", start + 2);
        if start + [scheme, vars, expand].iter().flatten().count() != arguments.len() {
            return Err(self.unsupported_call(call));
        }
        let scheme = match scheme {
            None if layout.venv_system_site.is_some() => "venv",
            None => "posix_prefix",
            items0
                if let Some(ast::ExprKind::StringLiteral(s)) =
                    items0.map(|node| node.classify())
                    && matches!(s.value().to_str(), "posix_prefix" | "venv") =>
            {
                s.value().to_str()
            }
            Some(arg) => {
                return Err(error(
                    self.source,
                    &arg,
                    "expected a literal 'posix_prefix' or 'venv' scheme",
                ));
            }
        };
        let expand = match expand {
            None => true,
            items0
                if let Some(ast::ExprKind::BooleanLiteral(b)) =
                    items0.map(|node| node.classify()) =>
            {
                b.value()
            }
            Some(arg) => return Err(literal(arg)),
        };
        let mut roots = Vec::new();
        match vars {
            None => {}
            Some(v) if v.is_none_literal_expr() => {}
            items0 if let Some(ast::ExprKind::Dict(dict)) = items0.map(|node| node.classify()) => {
                for item in dict.items() {
                    let (
                        Some(ast::ExprKind::StringLiteral(key)),
                        ast::ExprKind::StringLiteral(value),
                    ) = (item.key.map(|e| e.classify()), item.value.classify())
                    else {
                        return Err(literal(item.value));
                    };
                    let key = key.value().to_str();
                    if !matches!(key, "base" | "platbase" | "installed_base") {
                        return Err(error(
                            self.source,
                            &item.value,
                            "unsupported sysconfig path variable",
                        ));
                    }
                    roots.push((key, value.value().to_str()));
                }
            }
            Some(arg) => return Err(literal(arg)),
        }
        let path = |name| {
            layout
                .path_with_vars(scheme, name, expand, &roots)
                .map(unpacking::string)
                .ok_or_else(|| error(self.source, &call, "unknown sysconfig installation path"))
        };
        if let Some(name) = name {
            return path(name);
        }
        let entries = PATH_NAMES
            .iter()
            .map(|&name| Ok((unpacking::string(name), path(name)?)))
            .collect::<Result<_>>()?;
        Ok(Expr {
            ty: self.types.dict(Type::Str, Type::Str),
            kind: ExprKind::dict_pairs(entries),
        })
    }
}
