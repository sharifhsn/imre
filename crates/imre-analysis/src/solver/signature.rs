//! Errors in one alternative are local to that signature. Do not poison
//! the return facts of another target or skip argument evaluation.
use crate::{BindingError, Input};
use imre_ir::{Function, ParamMode, Program, Symbol};

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

impl BindingError {
    pub(super) fn duplicate(name: &str, key: &str) -> Self {
        Self {
            diagnostic: format!("multiple values for {key} in {name}"),
            message: format!("{name}() got multiple values for argument '{key}'"),
        }
    }

    pub(super) fn unexpected(
        p: &Program,
        f: &Function,
        unexpected: Symbol,
        keys: &[Symbol],
    ) -> Self {
        let name = p.name(f.name);
        let key = p.name(unexpected);
        let conflicts: Vec<_> = f
            .params
            .iter()
            .filter(|arg| arg.mode == ParamMode::PositionalOnly && keys.contains(&arg.name))
            .map(|arg| p.name(arg.name))
            .collect();
        let message = if conflicts.is_empty() {
            let mut text = format!("{name}() got an unexpected keyword argument '{key}'");
            let options: Vec<_> = f
                .params
                .iter()
                .filter(|arg| arg.mode.keyword())
                .map(|arg| p.name(arg.name))
                .collect();
            if let Some(best) = suggest(key, &options) {
                text.push_str(&format!(". Did you mean '{best}'?"));
            }
            text
        } else {
            format!(
                "{name}() got some positional-only arguments passed as keyword arguments: '{}'",
                conflicts.join(", ")
            )
        };
        Self {
            diagnostic: format!("unexpected keyword {key} for {name}"),
            message,
        }
    }

    pub(super) fn excess(p: &Program, f: &Function, given: usize, args: &[Option<Input>]) -> Self {
        let name = p.name(f.name);
        let positional = f.params.iter().filter(|arg| arg.mode.positional());
        let total = positional.clone().count();
        let required = positional
            .filter(|arg| !f.defaults.contains(&arg.name))
            .count();
        let amount = if required == total {
            total.to_string()
        } else {
            format!("from {required} to {total}")
        };
        let suffix = if total == required {
            plural(total)
        } else {
            "s"
        };
        let named = f
            .params
            .iter()
            .zip(args)
            .filter(|(param, arg)| param.mode == ParamMode::KeywordOnly && arg.is_some())
            .count();
        let extra = if named == 0 {
            String::new()
        } else {
            format!(
                " positional argument{} (and {named} keyword-only argument{})",
                plural(given),
                plural(named)
            )
        };
        let verb = if given == 1 && named == 0 {
            "was"
        } else {
            "were"
        };
        Self {
            diagnostic: format!("too many positional arguments to {name}"),
            message: format!(
                "{name}() takes {amount} positional argument{suffix} but {given}{extra} {verb} given"
            ),
        }
    }

    pub(super) fn missing(p: &Program, f: &Function, args: &[Option<Input>]) -> Self {
        let name = p.name(f.name);
        let mut absent = f
            .params
            .iter()
            .zip(args)
            .filter(|(_, input)| input.is_none())
            .map(|(param, _)| param);
        let first = absent.next().expect("missing argument");
        let positional = first.mode.positional();
        let group = if positional {
            "positional"
        } else {
            "keyword-only"
        };
        let mut fields: Vec<_> = std::iter::once(first)
            .chain(absent)
            .take_while(|param| param.mode.positional() == positional)
            .map(|param| format!("'{}'", p.name(param.name)))
            .collect();
        let count = fields.len();
        let last = fields.pop().unwrap();
        let names = match fields.as_slice() {
            [] => last,
            [one] => format!("{one} and {last}"),
            _ => format!("{}, and {last}", fields.join(", ")),
        };
        Self {
            diagnostic: format!("missing argument {} for {name}", p.name(first.name)),
            message: format!(
                "{name}() missing {count} required {group} argument{}: {names}",
                plural(count)
            ),
        }
    }
}

// CPython 3.14 compares UTF-8 bytes. Case-only changes cost half a
// substitution. Bound both candidate count and scratch space on errors.
fn suggest<'a>(name: &str, options: &[&'a str]) -> Option<&'a str> {
    if options.len() >= 750 {
        return None;
    }
    options
        .iter()
        .copied()
        .filter_map(|s| {
            let max = (name.len() + s.len() + 3) / 3;
            let mut left = name.as_bytes();
            let mut right = s.as_bytes();
            while !left.is_empty() && left.first() == right.first() {
                left = &left[1..];
                right = &right[1..];
            }
            while !left.is_empty() && left.last() == right.last() {
                left = &left[..left.len() - 1];
                right = &right[..right.len() - 1];
            }
            if left.is_empty() || right.is_empty() {
                let distance = 2 * (left.len() + right.len());
                return (distance <= max).then_some((distance, s));
            }
            if left.len().max(right.len()) > 40 {
                return None;
            }
            let mut costs: [usize; 41] = std::array::from_fn(|n| n * 2);
            for x in left {
                let mut previous = costs[0];
                costs[0] += 2;
                for (index, y) in right.iter().enumerate() {
                    let cost = usize::from(x != y) + usize::from(!x.eq_ignore_ascii_case(y));
                    let next = (previous + cost).min(2 + costs[index].min(costs[index + 1]));
                    previous = std::mem::replace(&mut costs[index + 1], next);
                }
            }
            let distance = costs[right.len()];
            (distance <= max).then_some((distance, s))
        })
        .min_by_key(|&(cost, _)| cost)
        .map(|(_, s)| s)
}
