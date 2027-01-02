//! Typed contracts at the Python/native boundary.
use super::{Obs, Solver};
use crate::{Fact, Kind, Site};
use imre_ir::{Symbol, native, syntax};

impl Solver<'_> {
    pub(super) fn compile_ast(
        &mut self,
        site: Site,
        args: &[imre_ir::Value],
        keys: &[Symbol],
    ) -> Fact {
        let [
            Some(source),
            Some(filename),
            Some(mode),
            flags,
            inherit,
            optimize,
            minor,
        ] = (match native::COMPILE.bind(self.p, args, keys) {
            Ok(slots) => slots,
            Err(e) => return self.unknown(site, e),
        })
        else {
            unreachable!("required arguments")
        };
        if [source, filename, mode]
            .iter()
            .any(|&&v| self.operand(v).kind() != Some(Kind::Str))
        {
            return self.unknown(site, "compile requires text source, filename and mode");
        }
        if !flags.is_some_and(|&v| {
            self.all_integers(v, |flags| {
                flags & native::ONLY_AST != 0
                    && flags & !(native::ONLY_AST | native::TYPE_COMMENTS | native::TOP_LEVEL_AWAIT)
                        == 0
            })
        }) || optimize.is_some_and(|&v| !self.all_integers(v, |x| matches!(x, -1 | 0)))
        {
            return self.unknown(site, "only unoptimized AST compilation is available");
        }
        if inherit
            .into_iter()
            .chain(minor)
            .any(|&v| !self.operand(v).kind().is_some_and(Kind::integer))
        {
            return self.unknown(site, "compile options require integers");
        }
        let kind = match self.operand(*mode).text().map(|s| self.p.name(s)) {
            Some("exec") => syntax::Kind::Module,
            Some("eval") => syntax::Kind::Expression,
            Some("single") => syntax::Kind::Interactive,
            _ => {
                self.out
                    .literal_requests
                    .insert(Site::new(site.function, *mode));
                return self.unknown(site, "compile requires one known parse mode");
            }
        };
        let Some(handle) = self.p.syntax_node(kind) else {
            return self.unknown(site, "missing native syntax declaration");
        };
        self.effect(Obs::Raise);
        self.effect(Obs::Allocate(site));
        Fact::object(Kind::Handle(handle), site)
    }
}

impl Solver<'_> {
    pub(super) fn field_result(
        &mut self,
        site: Site,
        object: &Fact,
        domain: syntax::Domain,
    ) -> Fact {
        self.effect(Obs::Raise);
        let Some(base) = self.p.syntax_class(syntax::Kind::Ast) else {
            return self.unknown(site, "missing native AST class");
        };
        let result = object.syntax_values(base, domain, self.out.policy.wrap());
        if result.bottom() {
            // An empty schema has no successful lookup. Use the same
            // unreachable normal placeholder as other raising calls.
            Fact::of(Kind::None)
        } else {
            result
        }
    }
}
