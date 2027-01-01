"""Check Imre declarations against rustc's unoptimized LLVM definitions.

Compare C calling convention, scalar types, arity and global storage. The
check doesn't cover pointee layouts, ownership, call sites or target-dependent
narrow integer extension. Print the names for the release archive checks.
"""

import re
import sys
from pathlib import Path


def scalar(value, *, parameter=False):
    value = re.sub(r" %\S+$| align \d+|\b(?:nonnull|zeroext)\b", "", value).strip()
    # LLVM pointer capture and memory effects do not change the C ABI.
    # Keep these parameter-only and reject unknown attributes, especially
    # those that introduce an indirect argument or change how it is passed.
    if parameter and re.fullmatch(r"ptr(?:\s+(?:nocapture|readonly))+", value):
        return "ptr"
    # Reject non-C conventions, varargs, aggregates and indirect parameters.
    if not re.fullmatch(r"void|ptr|double|i\d+", value):
        raise ValueError(f"unsupported LLVM scalar {value!r}")
    return value


def signatures(path, mode, declared=()):
    found = {}
    with path.open() as ir:
        for number, line in enumerate(ir, 1):
            if line.startswith(mode + " ") and " @imre_" in line:
                match = re.match(r"\w+ (.+?) @(imre_\w+)\(([^()]*)\)", line)
                if not match:
                    raise ValueError(f"{path}:{number} invalid {mode}: {line}")
                result, name, args = match.groups()
                if (
                    mode == "define"
                    and name.startswith("imre_py_")
                    and name not in declared
                ):
                    continue  # Only extensions use this Python.h function.
                try:
                    params = ", ".join(
                        scalar(arg, parameter=True) for arg in args.split(",") if args
                    )
                    shape = f"{scalar(result)}({params})"
                except ValueError as error:
                    raise ValueError(f"{path}:{number} {name}: {error}") from error
            elif line.startswith("@imre_"):
                if mode == "declare":
                    if " = external " not in line:
                        continue
                    match = re.fullmatch(
                        r"@(imre_\w+) = external (global|constant) i(8|64)", line.strip()
                    )
                    if not match:
                        raise ValueError(f"{path}:{number} invalid declaration: {line}")
                    name, kind, bits = match.groups()
                    size = alignment = str(int(bits) // 8)
                else:
                    match = re.match(
                        r"@(imre_\w+) = (global|constant) \[(\d+) x i8\] .*, align (\d+)",
                        line,
                    )
                    if not match:
                        raise ValueError(f"{path}:{number} invalid definition: {line}")
                    name, kind, size, alignment = match.groups()
                shape = f"{kind} {size} bytes, align {alignment}"
            else:
                continue
            if name in found:
                raise ValueError(f"{path}:{number} duplicate {name}")
            found[name] = shape
    if not {"imre_typed_start", "imre_os_seek_cur"} <= found.keys():
        raise ValueError(f"{path} does not contain the full native interface")
    return found


def main(probe, runtime):
    declared = signatures(probe, "declare")
    defined = signatures(runtime, "define", declared)
    errors = []
    for name in sorted(declared.keys() | defined.keys()):
        expected = declared.get(name, "missing")
        actual = defined.get(name, "missing")
        if expected != actual:
            errors.append(f"{name}: compiler {expected}, runtime {actual}")
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"Checked {len(declared)} native ABI symbols", file=sys.stderr)
    print("\n".join(sorted(declared)))


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
