//! Native host information for the bundled platform module.

use super::{Builtin, Expr, ExprKind, Type, Types, unpacking};

pub(super) fn text(symbol: &'static str) -> Expr {
    Expr {
        ty: Type::Str,
        kind: ExprKind::Builtin(Builtin::PlatformText(symbol), vec![]),
    }
}

fn tuple(types: &Types, fields: Vec<Expr>) -> Expr {
    Expr {
        ty: types.tuple(fields.iter().map(|field| field.ty).collect()),
        kind: ExprKind::Tuple(fields),
    }
}

pub(super) fn libc_ver(types: &Types) -> Expr {
    tuple(
        types,
        vec![
            text("imre_platform_libc_name"),
            text("imre_platform_libc_version"),
        ],
    )
}

pub(super) fn mac_ver(types: &Types) -> Expr {
    let version_info = tuple(types, vec![unpacking::string(""); 3]);
    tuple(
        types,
        vec![
            text("imre_platform_mac_release"),
            version_info,
            text("imre_platform_mac_machine"),
        ],
    )
}
