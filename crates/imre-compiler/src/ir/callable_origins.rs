//! Establish the representation of callable operands from their actual
//! definitions. A bound target elsewhere may have an identical signature.
//! A failed proof keeps the original diagnostic, never an inferred cast.

use super::*;
use std::collections::{HashMap, HashSet};

type Slot = (usize, usize);

#[derive(Default)]
struct Writes {
    known: bool,
    blocked: bool,
    waiting: usize,
    users: Vec<Slot>,
}

fn origin(mut value: &Expr) -> &Expr {
    loop {
        value = match &value.kind {
            ExprKind::Builtin(Builtin::FunctionWrappedSet { .. }, args) => &args[0],
            ExprKind::Scope { value, .. } => value,
            _ => return value,
        };
    }
}

#[derive(Default)]
pub(crate) struct Origins(HashMap<Slot, Writes>);

impl Origins {
    fn copy(&mut self, target: Slot, source: Slot) {
        if target != source {
            self.0.entry(target).or_default().waiting += 1;
            self.0.entry(source).or_default().users.push(target);
        }
    }

    fn write(
        &mut self,
        target: Slot,
        caller: usize,
        value: Option<&Expr>,
        proven: &impl Fn(&Expr) -> bool,
    ) {
        match value.map(origin) {
            Some(Expr {
                kind: ExprKind::Local(source),
                ..
            }) => self.copy(target, (caller, *source)),
            Some(expr) if proven(expr) => self.0.entry(target).or_default().known = true,
            _ => self.0.entry(target).or_default().blocked = true,
        }
    }

    /// Account for every caller and every local definition, irrespective
    /// of branch or textual order. A parameter with no closed inputs is
    /// unknown even if one later write has a known source.
    pub(crate) fn inspect(
        &mut self,
        id: usize,
        function: &Function,
        inputs: &[(usize, &CallArgs)],
        proven: &impl Fn(&Expr) -> bool,
    ) {
        let callable = |slot: usize| matches!(function.locals[slot], Type::Callable(_));
        for (index, &slot) in function.params.iter().enumerate() {
            if !callable(slot) {
                continue;
            }
            if inputs.is_empty() {
                self.0.entry((id, slot)).or_default().blocked = true;
            }
            for &(caller, args) in inputs {
                let actual = args.order.get(index).and_then(|&n| args.values.get(n));
                self.write((id, slot), caller, actual, proven);
            }
        }
        walk_nodes(&function.body, &mut |node, _| match node {
            // Clearing a local cannot install another callable.
            Node::Statement(Statement::Clear(_) | Statement::Scope { .. })
            | Node::Expression(Expr {
                kind: ExprKind::Scope { .. },
                ..
            }) => {}
            Node::Statement(Statement::Move(target, source)) if callable(*target) => {
                self.copy((id, *target), (id, *source));
            }
            other => node_writes(other, &mut |slot, value| {
                if callable(slot) {
                    self.write((id, slot), id, value, proven);
                }
            }),
        });
    }

    /// Resolve each copy edge once. A dependency ring cannot certify
    /// itself. A write of unknown provenance blocks all downstream users.
    pub(crate) fn solve(mut self) -> Proof {
        let mut work: Vec<_> = self
            .0
            .iter()
            .filter_map(|(&slot, info)| {
                (info.known && !info.blocked && info.waiting == 0).then_some(slot)
            })
            .collect();
        let mut plain = HashSet::new();
        while let Some(slot) = work.pop() {
            let info = self.0.remove(&slot).unwrap();
            plain.insert(slot);
            for user in info.users {
                let target = self.0.get_mut(&user).unwrap();
                target.waiting -= 1;
                if !target.blocked && target.waiting == 0 {
                    work.push(user);
                }
            }
        }
        Proof(plain)
    }
}

pub(crate) struct Proof(HashSet<Slot>);

impl Proof {
    pub(crate) fn contains(
        &self,
        id: usize,
        value: &Expr,
        proven: &impl Fn(&Expr) -> bool,
    ) -> bool {
        match origin(value) {
            Expr {
                kind: ExprKind::Local(slot),
                ..
            } => self.0.contains(&(id, *slot)),
            other => proven(other),
        }
    }
}
