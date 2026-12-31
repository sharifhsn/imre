//! Resolve recursive aliases at a pointer boundary. A list always has the
//! same handle ABI, even when its element mentions the original list via
//! one or more tuple fields. Ordinary shapes remain a DAG. The back edge
//! is a nominal list identity whose element lives in a separate table.

use super::{Shape, Type, Types};
use std::collections::{HashMap, HashSet};

type Site = (usize, usize);

#[derive(Default)]
pub(super) struct Lists {
    active: HashMap<Site, Option<usize>>,
    elements: HashMap<usize, Type>,
    edges: HashMap<Type, Vec<usize>>,
}

impl Types {
    /// An acyclic alias is just its ordinary, interned list shape. Allocate
    /// a nominal identity only if expansion actually reaches the same alias.
    pub(crate) fn list_alias<E>(
        &self,
        site: Site,
        element: impl FnOnce() -> Result<Type, E>,
    ) -> Result<Option<Type>, E> {
        let active = self.0.borrow().recursive.active.get(&site).copied();
        if let Some(active) = active {
            let id = active.unwrap_or_else(|| self.intern(Shape::RecursiveList(site)));
            self.0.borrow_mut().recursive.active.insert(site, Some(id));
            return Ok(Some(Type::List(id)));
        }
        self.0.borrow_mut().recursive.active.insert(site, None);
        let result = element();
        let back = self.0.borrow_mut().recursive.active.remove(&site).unwrap();
        let item = result?;
        let Some(id) = back else {
            return Ok(Some(self.list(item)));
        };
        let list = Type::List(id);
        if let Some(prior) = self.recursive_element(id) {
            return Ok((prior == item).then_some(list));
        }
        let Some(edges) = self.list_back_edges(item, list) else {
            return Ok(None);
        };
        let mut storage = self.0.borrow_mut();
        storage.recursive.elements.insert(id, item);
        storage.recursive.edges.extend(edges);
        // Inferred displays of the same elements must agree with annotated
        // parameters and returns. Keep the nominal shape for verification.
        storage.ids.insert(Shape::List(item), id);
        Ok(Some(list))
    }

    /// We can detach tuple fields during trial deletion. Refuse cycles
    /// without such a field, and owners whose traversal isn't described
    /// by the record, sequence, map and union descriptors.
    fn list_back_edges(&self, item: Type, list: Type) -> Option<HashMap<Type, Vec<usize>>> {
        let mut pending = vec![item];
        let mut seen = HashSet::new();
        let mut edges = HashMap::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            match ty {
                Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes | Type::None => {}
                Type::Tuple(_) if self.is_plain_tuple(ty) => {
                    for (index, field) in self.fields(ty)?.into_iter().enumerate() {
                        if field == list {
                            edges.entry(ty).or_insert_with(Vec::new).push(index);
                        } else {
                            pending.push(field);
                        }
                    }
                }
                Type::Dict(_) => {
                    let (key, value) = self.mapping(ty)?;
                    if !matches!(key, Type::Str | Type::Int) {
                        return None;
                    }
                    pending.push(value);
                }
                Type::Union(_) => pending.extend(self.members(ty)?),
                _ => return None,
            }
        }
        (!edges.is_empty()).then_some(edges)
    }

    pub(super) fn recursive_element(&self, id: usize) -> Option<Type> {
        self.0.borrow().recursive.elements.get(&id).copied()
    }

    pub(crate) fn recursive_list(&self, ty: Type) -> bool {
        matches!(ty, Type::List(id) if self.recursive_element(id).is_some())
    }

    pub(crate) fn recursive_tuple(&self, ty: Type) -> bool {
        matches!(ty, Type::Tuple(_)) && self.0.borrow().recursive.edges.contains_key(&ty)
    }

    pub(crate) fn recursive_slots(&self, ty: Type) -> Option<Vec<usize>> {
        self.0.borrow().recursive.edges.get(&ty).cloned()
    }

    pub(crate) fn has_recursive_lists(&self) -> bool {
        !self.0.borrow().recursive.elements.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursion_uses_one_identity_and_only_its_back_edges() {
        let types = Types::default();
        let site = (2, 3);
        let expand = || {
            types
                .list_alias::<()>(site, || {
                    let tail = types.list_alias::<()>(site, || unreachable!())?.unwrap();
                    Ok(types.tuple(vec![Type::Int, tail, Type::Bool, tail]))
                })
                .unwrap()
                .unwrap()
        };
        let chain = expand();
        let count = types.shape_count();
        assert_eq!(expand(), chain);
        let row = types.element(chain).unwrap();
        assert_eq!(types.list(row), chain);
        assert_eq!(types.shape_count(), count);
        assert_eq!(types.recursive_slots(row), Some(vec![1, 3]));
        assert!(types.children(chain).is_empty());
        assert_eq!(types.describe(chain, &|_| unreachable!()), "list[...]");
        assert!(types.recursive_slots(types.tuple(vec![chain])).is_none());
        types.verify_shapes(0).unwrap();
    }

    #[test]
    fn ordinary_lists_keep_structural_identity_after_a_failed_resolution() {
        let types = Types::default();
        let site = (10, 3);
        assert!(types.list_alias(site, || Err(())).is_err());
        let words = types
            .list_alias::<()>(site, || Ok(Type::Str))
            .unwrap()
            .unwrap();
        assert_eq!(words, types.list(Type::Str));
        assert_eq!(types.children(words), vec![Type::Str]);
        assert!(!types.has_recursive_lists());
        types.verify_shapes(0).unwrap();
    }

    #[test]
    fn a_list_cannot_own_itself_without_a_traceable_field() {
        let types = Types::default();
        let site = (4, 1);
        let list = types.list_alias::<()>(site, || {
            Ok(types.list_alias::<()>(site, || unreachable!())?.unwrap())
        });
        assert_eq!(list, Ok(None));
        assert!(!types.has_recursive_lists());
    }
}
