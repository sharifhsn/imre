//! Declaration-only bindings can appear in annotations or unreachable code.

use super::{Binding, Intrinsic, IntrinsicModule};

pub(super) fn module(name: &str) -> Option<&'static str> {
    ["_tokenize", "configparser", "email.message", "email.policy"]
        .into_iter()
        .find(|&known| known == name)
}

pub(super) fn symbol(owner: IntrinsicModule, name: &str) -> Option<Binding> {
    use IntrinsicModule as M;
    let child = match (owner, name) {
        (M::Email, "message") => Some("email.message"),
        (M::Email, "policy") => Some("email.policy"),
        _ => None,
    };
    if let Some(child) = child {
        return Some(Binding::IntrinsicModule(M::Declaration(child)));
    }
    let symbol = match (owner, name) {
        (M::Typing, "AnyStr") => "typing.AnyStr",
        (M::Typing, "NoReturn") => "typing.NoReturn",
        (M::Typing, "Never") => "typing.Never",
        (M::Warnings, "deprecated") => "warnings.deprecated",
        (M::Typing, "TypedDict") => "typing.TypedDict",
        (M::Typing, "TypeGuard") => "typing.TypeGuard",
        (M::Typing, "Generator") => "typing.Generator",
        (M::Typing, "SupportsInt") => "typing.SupportsInt",
        (M::Typing, "SupportsIndex") => "typing.SupportsIndex",
        (M::Typing, "SupportsFloat") => "typing.SupportsFloat",
        (M::CollectionsAbc, "Generator") => "collections.abc.Generator",
        (M::CollectionsAbc, "Collection") => "collections.abc.Collection",
        (M::Typing, "Collection") => "typing.Collection",
        (M::ImportlibResources, "files") => "importlib.resources.files",
        (M::Declaration("_tokenize"), "TokenizerIter") => "_tokenize.TokenizerIter",
        (M::Declaration("configparser"), "ConfigParser") => "configparser.ConfigParser",
        (M::Declaration("email.message"), "Message") => "email.message.Message",
        (M::Declaration("email.policy"), "compat32") => "email.policy.compat32",
        _ => return None,
    };
    Some(Binding::Intrinsic(Intrinsic::Declaration(symbol)))
}
