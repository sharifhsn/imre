use super::Solver;
use crate::{Affix, Fact, Kind, Place};

fn bound(value: Option<&Fact>) -> Option<Option<i128>> {
    match value {
        Some(f) if f.kind() != Some(Kind::None) => Some(Some(i128::from(f.exact_int()?))),
        _ => Some(None),
    }
}

impl Solver<'_> {
    /// Follow the receiver through copies, closures and parameters. Stop at
    /// the first match, since later tuple entries may be invalid.
    pub(super) fn literal_affix(
        &mut self,
        direction: Affix,
        receiver: &Fact,
        args: &[Fact],
    ) -> Option<bool> {
        if receiver.kind() != Some(Kind::Str) {
            return None;
        }
        let program = self.p;
        let window = ty_python_algorithms::sequence::affix_window(
            program.name(receiver.text?),
            bound(args.get(1))?,
            bound(args.get(2))?,
        );
        let matches = |value: &Fact| {
            if value.kind() != Some(Kind::Str) {
                return None;
            }
            let needle = program.name(value.text?);
            Some(window.is_some_and(|s| match direction {
                Affix::Prefix => s.starts_with(needle),
                Affix::Suffix => s.ends_with(needle),
            }))
        };
        let needle = &args[0];
        let Some(Kind::Tuple(n)) = needle.kind() else {
            return matches(needle);
        };
        for i in 0..n {
            if matches(&self.each(needle, |site| Place::Component(site, i)))? {
                return Some(true);
            }
        }
        Some(false)
    }
}
