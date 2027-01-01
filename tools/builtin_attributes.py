"""Freeze CPython's attribute surface for closed native scalar layouts."""

import argparse
import re
import sys
from collections import defaultdict
from pathlib import Path

TARGET = (
    Path(__file__).resolve().parents[1]
    / "crates/imre-compiler/src/frontend/builtin_attributes.rs"
)

# Only layouts without instance dictionaries, descriptor failures, or
# application-defined attribute hooks. Type objects have a different surface.
SAMPLES = (
    ("Type::None", (None,)),
    ("Type::Bool | Type::BoolLiteral(_)", (True, False)),
    ("Type::Int | Type::IntLiteral(_)", (0, -(1 << 100))),
    ("Type::Float", (0.0, float("nan"))),
    ("Type::Str | Type::StrLiteral(_)", ("", "abc")),
    ("Type::Bytes", (b"", b"abc")),
    ("Type::ByteArray", (bytearray(),)),
    ("Type::Range", (range(0), range(2))),
    ("Type::RegexPattern | Type::RegexBytesPattern", (re.compile(""), re.compile(b""))),
    ("Type::RegexMatch | Type::RegexBytesMatch", (re.match("", ""), re.match(b"", b""))),
)


def surface(value: object) -> set[str]:
    names = set().union(*(vars(cls) for cls in type(value).__mro__))
    if names != set(dir(value)) or any(not hasattr(value, name) for name in names):
        raise ValueError(f"instance-specific descriptors on {type(value)}")
    return names


def generate() -> str:
    if sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        raise ValueError("run with CPython 3.14.5")
    masks: dict[str, int] = defaultdict(int)
    lines = [
        "//! Generated with CPython 3.14.5 by tools/builtin_attributes.py.",
        "//! Compiler metadata only. No strings or masks enter the executable.",
        "",
        "use super::Type;",
        "",
        "pub(super) fn present(ty: Type, name: &str) -> Option<bool> {",
        "    let bit = match ty {",
    ]
    for index, (pattern, (first, *others)) in enumerate(SAMPLES):
        names = surface(first)
        if any(surface(other) != names for other in others):
            raise ValueError(f"variable shape for {pattern}")
        lines.append(f"        {pattern} => {1 << index:#05x},")
        for name in names:
            if not name.isascii() or not name.isidentifier():
                raise ValueError(name)
            masks[name] |= 1 << index
    lines.extend(
        [
            "        _ => return None,",
            "    };",
            "    Some(",
            "        MEMBERS",
            "            .binary_search_by(|(key, _)| key.cmp(&name))",
            "            .is_ok_and(|id| MEMBERS[id].1 & bit != 0),",
            "    )",
            "}",
            "",
            "const MEMBERS: &[(&str, u16)] = &[",
        ]
    )
    for name, mask in sorted(masks.items()):
        lines.append(f'    ("{name}", {mask:#05x}),')
    return "\n".join([*lines, "];", ""])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    result = generate()
    if parser.parse_args().check:
        if TARGET.read_text(encoding="utf-8") != result:
            raise SystemExit(f"stale {TARGET}")
    else:
        TARGET.write_text(result, encoding="utf-8")
