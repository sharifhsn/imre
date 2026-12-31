"""Find the native overlap in the pinned workload catalogue and measure it.

Use an unchanged script or its catalogue driver by default. Keep build failures
and disagreements visible, without ranking a program with different output.
"""

import argparse
import ast
import difflib
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

import run as suite
from benchmark import link_flags, link_options
from codon_native.build_cache import cached_build
from codon_native.build_cache import codon_identity as toolchain


def codon_flags(args):
    """Keep the native build, latency runs and cache identity in the same mode."""
    mode = "-release-quick" if getattr(args, "codon_quick", False) else "-release"
    return [mode, "-numerics=py"]


def build(command, work, *, env=None):
    result = subprocess.run(
        command, cwd=work, env=env, capture_output=True, check=False
    )
    message = result.stderr.decode(errors="replace").replace(str(work), "<work>")
    return {
        "returncode": result.returncode,
        "diagnostic": re.sub(r"\x1b\[[0-9;]*m", "", message).splitlines()[:3],
    }


def codon_identity(args, hashes):
    return toolchain(args.codon, hashes, codon_flags(args))


@contextmanager
def script_workspace(builds, name):
    """Recreate the same absolute path for binaries that embed __file__."""
    if not builds:
        with tempfile.TemporaryDirectory() as directory:
            yield Path(directory)
        return
    work = builds.resolve() / name / "work"
    work.mkdir(parents=True, exist_ok=False)
    try:
        yield work
    finally:
        shutil.rmtree(work)


def reference_build(args, spec, script, entry, work, env, binary):
    path_dependent = b"__file__" in entry.read_bytes()
    source = script if path_dependent else entry
    command = [args.codon, "build", *codon_flags(args), source, "-o", binary]
    shim = Path(env["CODON_PATH"]) / "__future__.codon" if env else None
    if env is None and entry == script:
        # Drivers import the pinned module beside the script.
        env = {**os.environ, "CODON_PATH": str(script.parent)}

    def compile_binary():
        if entry == source:
            return build(command, work, env=env)
        # Codon embeds the compile-time path. Install an adapted entry only
        # while compiling this temporary copy, preserving the other engines' input.
        original = script.read_bytes()
        try:
            script.write_bytes(entry.read_bytes())
            return build(command, work, env=env)
        finally:
            script.write_bytes(original)

    if not args.codon_builds:
        return compile_binary()
    folder = args.codon_builds / spec["name"]
    key = {
        "toolchain": args.codon_identity,
        "source": spec["sha256"],
        "script": str(script.relative_to(work)),
        "script_sha256": suite.sha256(script),
        "entry": suite.sha256(entry),
        "future": suite.sha256(shim) if shim else None,
    }
    if path_dependent:
        key["source_path"] = str(script.resolve())
    return cached_build(folder, key, binary, compile_binary)


def print_compatibility(script, directory):
    """Supply the unused Python 3 future feature name only for a plain import."""
    text = script.read_text(encoding="utf-8")
    imports = [
        node
        for node in ast.walk(ast.parse(text))
        if isinstance(node, ast.ImportFrom) and node.module == "__future__"
    ]
    if (
        len(imports) != 1
        or imports[0].level
        or [(item.name, item.asname) for item in imports[0].names]
        != [("print_function", None)]
        or text.count("print_function") != 1
    ):
        raise ValueError("expected a single unused print_function import")
    path = directory / "__future__.codon"
    path.write_text("print_function = True\n", encoding="utf-8")
    return {**os.environ, "CODON_PATH": str(directory)}


def normalize_continuations(script, *, required=True):
    """Remove escaped first newlines from multiline literals in a staged copy.

    Codon can preserve a literal backslash and newline there. This optional
    comparison requires an identical Python syntax tree for this edit
    and the original output checksums.
    """
    source = script.read_text(encoding="utf-8")
    updated, count = source, 0
    for quote in ('"""', "'''"):
        pattern = quote + "\\\n"
        count += updated.count(pattern)
        updated = updated.replace(pattern, quote)
    if not count:
        if not required:
            return 0
        raise ValueError(f"No leading literal continuation in {script.name}")
    if ast.dump(ast.parse(source)) != ast.dump(ast.parse(updated)):
        raise ValueError(f"Continuation changes the syntax of {script.name}")
    script.write_text(updated, encoding="utf-8")
    return count


def argument_values(source):
    """Unbox the tagged values returned by Codon's argparse.Namespace.

    Only edit reads of statically declared arguments on the pinned drivers.
    Preserve the original parser, flags, file handling and benchmark body.
    """
    tree = ast.parse(source)
    unbox = {}
    for node in ast.walk(tree):
        if not (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and node.func.attr == "add_argument"
        ):
            continue
        flags = [ast.literal_eval(arg) for arg in node.args]
        kw = {arg.arg: arg.value for arg in node.keywords}
        if "dest" in kw:
            name = ast.literal_eval(kw["dest"])
        else:
            flag = next((s for s in flags if s.startswith("--")), flags[0])
            name = flag.lstrip("-").replace("-", "_")
        kind = ast.unparse(kw["type"]) if "type" in kw else "str"
        if name in unbox or "action" in kw or None in kw:
            raise ValueError(f"ambiguous argument {name}")
        if "nargs" in kw:
            if ast.literal_eval(kw["nargs"]) != "+" or kind != "str":
                raise ValueError(f"unsupported argument list {name}")
            unbox[name] = f"[v.as_str() for v in args.{name}.values()]"
        elif kind in ("str", "int"):
            unbox[name] = f"args.{name}.as_{kind}()"
        elif kind in ("Path", "pathlib.Path"):
            unbox[name] = f"args.{name}.as_type({kind})"
        else:
            raise ValueError(f"unsupported argument type {kind}")
    edits = []
    for node in ast.walk(tree):
        if (
            isinstance(node, ast.Attribute)
            and isinstance(node.value, ast.Name)
            and node.value.id == "args"
        ):
            if node.attr not in unbox or not isinstance(node.ctx, ast.Load):
                raise ValueError(f"unexpected argument access {node.attr}")
            value = unbox[node.attr]
        elif isinstance(node, ast.Name) and node.id == "__doc__":
            if not isinstance(node.ctx, ast.Load):
                raise ValueError("module docstring is reassigned")
            value = repr(ast.get_docstring(tree, clean=False))
        else:
            continue
        if node.lineno != node.end_lineno:
            raise ValueError("multiline argument access")
        edits.append((node.lineno - 1, node.col_offset, node.end_col_offset, value))
    if not edits or not unbox:
        raise ValueError("no argument projections")
    # AST offsets count UTF-8 bytes, including inside f-strings.
    lines = source.encode().splitlines(keepends=True)
    for i, start, end, value in sorted(edits, reverse=True):
        lines[i] = lines[i][:start] + value.encode() + lines[i][end:]
    return b"".join(lines).decode()


def path_walk(source):
    """Map simple top-down walks over the suite's symlink-free trees."""
    # Path.walk and os.walk classify directory symlinks differently. These
    # fixture trees contain only regular directories, files and hard links.
    calls = [
        node
        for node in ast.walk(ast.parse(source))
        if isinstance(node, ast.Call)
        and isinstance(node.func, ast.Attribute)
        and isinstance(node.func.value, ast.Name)
        and node.func.value.id == "os"
        and node.func.attr == "walk"
    ]
    if (
        not calls
        or len(calls) != source.count("os.walk(")
        or any(
            len(call.args) != 1
            or call.keywords
            or not isinstance(call.args[0], (ast.Constant, ast.Name))
            for call in calls
        )
        or "_native_walk" in source
        or "_NativePath" in source
    ):
        raise ValueError("expected simple os.walk calls")
    shim = """from pathlib import Path as _NativePath

def _native_walk(start):
    for parent, directories, files in _NativePath(start).walk():
        current = str(parent)
        if start == "." and current != ".":
            current = "./" + current
        yield current, directories, files

"""
    return shim + source.replace("os.walk(", "_native_walk(")


def write_lines(source):
    """Keep one file write per element on Codon's native text streams."""
    return re.sub(
        r'^( +)open\((fpath|args\.output\.as_str\(\)), "w"\)\.writelines\((output|output_lines)\)$',
        r'\1with open(\2, "w") as stream:'
        "\n"
        r"\1    for item in \3:"
        "\n"
        r"\1        stream.write(item)",
        source,
        flags=re.MULTILINE,
    )


def argument_checks(source):
    """Make the pinned argument drivers' element types explicit for Codon."""
    projected = argument_values(source)
    # The adjacency lists store integers from the two int() conversions.
    projected = projected.replace(
        "node_id_to_neighborsIds_dict = dict()",
        "node_id_to_neighborsIds_dict: dict[int, set[int]] = dict()",
    ).replace(
        "node_id_to_neighborsIds_dict[node_i] = set()",
        "node_id_to_neighborsIds_dict[node_i] = set[int]()",
    )
    # The three numeric groups in the version pattern are all mandatory.
    projected = projected.replace(
        "return version_match.groups()",
        'return [component or "" for component in version_match.groups()]',
    )
    return write_lines(projected)


def directory_checks(source):
    """Keep the two captured groups and the original per-line file writes."""
    source = path_walk(source)
    # In this tracer pattern both groups are mandatory. Codon's findall
    # returns full matches, so collect the two groups from finditer.
    source = source.replace(
        "pattern.findall(text)",
        '[(m.group(1) or "", m.group(2) or "") for m in pattern.finditer(text)]',
    )
    return write_lines(source)


API_CASES = {
    "bazel-lock",
    "blender-bytes",
    "blender-cmake",
    "cmake",
    "duckdb-extensions",
    "esp-rom",
    "espnet-split",
    "galaxy-fasta",
    "galaxy-length",
    "godot-headers",
    "harfbuzz",
    "libadwaita-palette",
    "libvirt-merge",
    "llama.cpp",
    "lwip-sarif",
    "meson-clean",
    "ruff-checksums",
    "systemd",
    "uv-checksums",
    "verkko",
    "wireshark-ignore",
}


def native_apis(name, source):
    """Express missing standard-library calls on the pinned inputs only."""

    def edit(before, after, *, expected=1):
        nonlocal source
        if source.count(before) != expected:
            raise ValueError(f"unexpected {name} source at {before!r}")
        source = source.replace(before, after)

    if name in ("cmake", "godot-headers"):
        writes = r"\1for _line in \2:\n\1    f.write(_line)"
        if name == "cmake":
            # A successful open always returns a truthy file.
            edit("if not f:", "if f is None:")
            # The output stays bound until interpreter shutdown in this script.
            writes += r"\n\1f.close()"
        source, count = re.subn(
            r"^( *)f\.writelines\((newlines|lines)\)$",
            writes,
            source,
            flags=re.MULTILINE,
        )
        if count != (1 if name == "cmake" else 2):
            raise ValueError(f"unexpected number of {name} writes")
    elif name == "bazel-lock":
        edit("from __future__ import annotations\n", "")
        edit("from collections.abc import Sequence\n", "")
        edit("argv: Sequence[str]", "argv: list[str]")
        edit("if value is not None:", "if not value.is_null():")
    elif name in ("ruff-checksums", "uv-checksums"):
        edit("from __future__ import annotations\n", "")
        if name == "ruff-checksums":
            edit('artifact["kind"] !=', 'artifact["kind"].as_str() !=')
        else:
            edit("artifacts: dict[str, dict] =", "artifacts =")
            edit("if artifact is None:", "if artifact.is_null():")
        # Keep mutations in the parsed object, including an existing checksums map.
        edit(
            'artifact.setdefault("checksums", {})["sha256"] = checksum',
            'if "checksums" not in artifact:\n'
            '            artifact["checksums"] = json.JSON.object()\n'
            '        artifact["checksums"]["sha256"] = checksum',
        )
        source = argument_values(source)
    elif name == "systemd":
        csv = Path(__file__).with_name("codon_csv.py")
        edit("from csv import reader", csv.read_text())
    elif name == "harfbuzz":
        # The generated headers and their copies are distinct regular files.
        doc = ast.get_docstring(ast.parse(source), clean=False)
        if not doc:
            raise ValueError("expected the usage string")
        edit("__doc__", repr(doc))
        edit("import os, sys, shutil", "import os, sys\nfrom pathlib import Path")
        edit(
            "shutil.copyfile(OUTPUT, src_copy)",
            "Path(src_copy).write_bytes(Path(OUTPUT).read_bytes())",
        )
    elif name == "esp-rom":
        # The ROM catalogue contains ASCII dates and addresses. Each
        # comparison reads up to four little-endian bytes, even at the end.
        edit("import posixpath", "")
        edit("posixpath.join(", "os.path.join(")
        edit(
            "from textwrap import indent",
            """def indent(text: str, prefix: str) -> str:
    return ''.join(prefix + line if line.strip() else line for line in text.splitlines(True))


def little(text: str) -> int:
    value = 0
    for i, byte in enumerate(text.encode("utf-8")):
        value |= byte << (8 * i)
    return value""",
        )
        edit(
            "int.from_bytes(bytes(date_str[i : i + 4], 'utf-8'), 'little')",
            "little(date_str[i : i + 4])",
        )
        edit("    r = []", "    r: list[str] = []")
        edit("os.getenv('ESP_ROM_ELF_DIR')", "os.getenv('ESP_ROM_ELF_DIR', '')")
        edit("enumerate(roms[target], 1)", "enumerate(roms[target].values(), 1)")
        edit("k['build_date_str_addr']", "k['build_date_str_addr'].as_str()")
        edit("k['build_date_str']", "k['build_date_str'].as_str()")
        edit('k["build_date_str"]', 'k["build_date_str"].as_str()')
        edit('k["rev"]', 'k["rev"].as_int()')
    elif name == "espnet-split":
        # The parser collects one or more Path arguments. Project once
        # after parsing, before checking counts and reading the same files.
        doc = ast.get_docstring(ast.parse(source), clean=False)
        if not doc:
            raise ValueError("expected the usage string")
        edit("import logging", "import sys")
        edit("__doc__", repr(doc))
        edit(
            '    logging.basicConfig(level=logging.INFO, format="%(levelname)s: %(message)s")',
            "",
        )
        edit(
            """        logging.warning(
            "%d of %d keys have no length in %s; they count as the median",
            missing,
            len(keys),
            args.lengths,
        )""",
            """        print(
            f"WARNING: {missing} of {len(keys)} keys have no length in {args.lengths}; they count as the median",
            file=sys.stderr,
        )""",
        )
        for field, uses in (("outputs", 5), ("lengths", 2), ("key_file", 2)):
            edit(f"args.{field}", f"parsed_{field}", expected=uses)
        edit(
            "    args = parser.parse_args()",
            """    args = parser.parse_args()
    parsed_key_file = args.key_file.as_type(Path)
    parsed_lengths = args.lengths.as_type(Path)
    parsed_outputs = [v.as_type(Path) for v in args.outputs.values()]""",
        )
        edit(
            "    lines_of_part = [[] for _ in parsed_outputs]",
            "    lines_of_part: list[list[str]] = [[] for _ in parsed_outputs]",
        )
        edit(
            "            f.writelines(part_lines)",
            "            for line in part_lines:\n                f.write(line)",
        )
    elif name == "duckdb-extensions":
        edit("import shutil\n", "")
        edit(
            "shutil.copyfile(source, destination)",
            "destination.write_bytes(source.read_bytes())",
        )
        source = argument_values(source)
    elif name == "llama.cpp":
        # The only log call is a usage diagnostic to the default stderr handler.
        edit("import logging\n", "")
        edit(
            'logger = logging.getLogger("opencl-embed-kernel")',
            'def _info(message: str):\n    sys.stderr.write("INFO:opencl-embed-kernel:" + message + "\\n")',
        )
        edit("    logging.basicConfig(level=logging.INFO)\n", "")
        edit("logger.info(", "_info(")
    elif name == "lwip-sarif":
        # JSON objects, arrays and scalar leaves have one tagged Codon type.
        edit("s.get('runs', [])", "s.get('runs', list[json.JSON]()).values()")
        edit("run.get('results', [])", "run.get('results', list[json.JSON]()).values()")
        edit("rules_metadata[rule_index]", "rules_metadata[rule_index.as_int()]")
        edit("if rule_level == 'error':", "if rule_level.as_str() == 'error':")
        # Preserve list subscripting and the actual error from that operation.
        for path in (
            "run['tool']['driver']['rules']",
            "run['tool']['extensions'][0]['rules']",
        ):
            edit(path, f"list({path}.values())")
        edit(
            "print(e, rule_index, len(rules_metadata))",
            "print(e, rule_index.as_int(), len(rules_metadata))",
        )
    elif name == "verkko":
        edit("cut_nodes.intersection(nodes)", "cut_nodes.intersection(set(nodes))")
    elif name == "libvirt-merge":
        edit("unit = {}", "unit: dict[str, list[str]] = {}")
        edit("unit[current_section] = []", "unit[current_section] = list[str]()")
    elif name == "galaxy-fasta":
        # Codon reports its compiler version in sys.version_info. Require
        # the tested compiler version when the Python version test is inapplicable.
        edit(
            "assert sys.version_info[:2] >= (2, 4)",
            'if sys.version.endswith(" (Codon)"):\n'
            "    assert (sys.version_info.major, sys.version_info.minor, "
            "sys.version_info.micro) == (0, 20, 9)\n"
            "else:\n"
            "    assert (sys.version_info.major, sys.version_info.minor) >= (2, 4)",
        )
    elif name == "galaxy-length":
        # A positive slice with an absent stop goes through the last item.
        edit("keep_first_char = None", "keep_first_char = sys.maxsize")
    elif name == "meson-clean":
        edit("from __future__ import annotations", "")
        edit("import typing as T", "")
        edit("T.List[str]", "list[str]")
        source = path_walk(source)
    elif name == "wireshark-ignore":
        # Pinned ASCII names and patterns with no escapes or bracket
        # expressions. Flags zero lets '*' match slashes and leading dots.
        edit("import fnmatch", "from C import fnmatch(cobj, cobj, i32) -> i32")
        edit(
            "fnmatch.fnmatchcase(f, p)",
            "fnmatch(p.c_str(), f.c_str(), i32(0)) == i32(0)",
        )
    elif name == "libadwaita-palette":
        # Each match sees one line, including its optional terminal newline.
        # In CPython $ already matches just before that newline. Use raw
        # regex escapes and request the same boundary in RE2.
        pattern = r"^\$(\w+)_([1-5]):\s*(#\w+);$"
        edit(f"re.compile('{pattern}')", f"re.compile(r'(?m){pattern}')")
    elif name == "blender-cmake":
        # Codon's RE2 options leave ^ at the start of the entire string
        # here. The inline flag applies to the same expression and preserves
        # match offsets into the original, unsplit file.
        edit(r're.finditer(r"^\s*option', r're.finditer(r"(?m)^\s*option')
        edit(", file_data, re.MULTILINE):", ", file_data):")
    elif name == "blender-bytes":
        edit("bytes(data_as_list)", "_native_bytes(data_as_list)")
        # CPython closes both local handles on return. A buffered Codon
        # file may still hold the entire result when sys.exit runs.
        edit(
            "    size = fpout.write(data)",
            "    size = fpout.write(data)\n    fpout.close()\n    fpin.close()",
        )
        # Codon has the native byte storage constructor but no bytes(list).
        source = (
            """def _native_bytes(values: list[int]) -> bytes:
    data = Ptr[u8](len(values))
    for index, value in enumerate(values):
        if value < 0 or value > 255:
            raise ValueError("bytes must be in range(0, 256)")
        data[index] = u8(value)
    return bytes(data, len(values))

"""
            + source
        )
    else:
        raise ValueError(f"no native API adapter for {name}")
    return source


def compare(job, commands, work, samples, timeout, activate):
    result = {"job": job.name, "outputs": job.outputs, "controls": []}
    for case in job.checks:
        activate("imre")
        suite.verify_case(case, {k: commands[k] for k in ("cpython", "imre")}, work)
        status = {"name": case.name}
        activate("codon")
        try:
            suite.execute(case, commands["codon"], work, traceback=bool(case.traceback))
        except (ValueError, RuntimeError) as exc:
            status["codon_error"] = str(exc)[:512]
        result["controls"].append(status)
    wall = {name: [] for name in commands}
    for sample in range(-1, samples):
        for engine in suite.engine_order(commands, sample):
            activate(engine)
            try:
                elapsed = suite.invoke(job, commands[engine], work, timeout=timeout)
            except (ValueError, RuntimeError, subprocess.TimeoutExpired) as exc:
                result["excluded"] = str(exc)[:512]
                result["failed_engine"] = engine
                result["failed_sample"] = sample
                return result
            if sample >= 0:
                wall[engine].append(elapsed)
    result["samples_ns"] = wall
    result["median_ns"] = {k: statistics.median(v) for k, v in wall.items()}
    return result


def measure(spec, args, work, cache):
    script = suite.stage_source(spec, work, cache)
    original = suite.sha256(script)
    edits = normalize_continuations(script) if args.literal_continuations else 0
    # In-tree scripts resolve the checkout relative to sys.argv[0].
    # Match the catalogue runner even when the build uses an adapter.
    codon = script.with_name("codon-binary")
    native = script.with_name("imre-binary")
    adaptation = {}
    with tempfile.TemporaryDirectory() as directory:
        entry = script
        future = args.python3_print
        if args.argument_values or args.path_walk or args.native_apis:
            before = script.read_text()
            if args.path_walk:
                diff, after = "path_walk_diff", directory_checks(before)
            elif args.argument_values:
                diff, after = "argument_value_diff", argument_checks(before)
            else:
                diff, after = "native_api_diff", native_apis(spec["name"], before)
            entry = Path(directory) / script.name
            entry.write_text(after)
            changed = normalize_continuations(entry, required=False)
            if changed:
                after = entry.read_text()
            future = "from __future__ import" in after
            adaptation = {
                "codon_entry_sha256": suite.sha256(entry),
                "codon_literal_continuations_removed": changed,
                diff: "".join(
                    difflib.unified_diff(
                        before.splitlines(True),
                        after.splitlines(True),
                        fromfile=script.name,
                        tofile=entry.name,
                        n=0,
                    )
                ),
            }
        env = print_compatibility(script, Path(directory)) if future else None
        compiled = reference_build(args, spec, script, entry, work, env, codon)
    row = {
        "source": spec["source"],
        "source_sha256": spec["sha256"],
        "original_entry_sha256": original,
        "literal_continuations_removed": edits,
        "entry_sha256": suite.sha256(script),
        "codon": compiled,
        **adaptation,
    }
    if row["codon"]["returncode"]:
        return row
    row["codon_sha256"] = suite.sha256(codon)
    if args.build_only:
        return row
    flags = [
        "--no-cache",
        "--opt-level",
        "3",
        "--runtime",
        args.runtime,
        "--clang",
        args.clang,
        *args.link_flags,
    ]
    if spec.get("driver"):
        flags.append("--reachable-only")
    row["imre"] = build([args.compiler, "build", *flags, script, "-o", native], work)
    if row["imre"]["returncode"]:
        return row
    row["imre_sha256"] = suite.sha256(native)
    python = [sys.executable, "-Es" if spec.get("driver") else "-I", script]
    if spec["name"] in {"libadwaita-palette", "grpc-tracers"}:
        python.insert(2, "-Wignore::SyntaxWarning")
    # The original runner leaves exactly one executable beside the script.
    # A tree walk can observe even the presence of an unused second binary.
    # Link the selected program at the same path before starting the timer.
    slot = script.with_name("native")
    commands = {"cpython": python, "imre": [slot], "codon": [slot]}
    with tempfile.TemporaryDirectory(dir=work.parent) as staging:
        stored = {
            "imre": native.rename(Path(staging) / "imre"),
            "codon": codon.rename(Path(staging) / "codon"),
        }
        slot.hardlink_to(stored["imre"])

        def activate(engine):
            if engine != "cpython":
                slot.unlink()
                slot.hardlink_to(stored[engine])

        row["cases"] = [
            compare(job, commands, work, args.samples, args.timeout, activate)
            for job in suite.workloads.prepare(spec, work, cache)
        ]
    return row


def main():
    specs, *_ = suite.catalogue()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codon", required=True, type=Path)
    parser.add_argument("--compiler", type=Path, default=Path("target/release/imre"))
    parser.add_argument(
        "--runtime", type=Path, default=Path("target/release/libimre_runtime.a")
    )
    parser.add_argument("--clang", default="clang-18")
    link_options(parser)
    parser.add_argument("--cache", type=Path, default=suite.HERE.parent / "local/oss")
    parser.add_argument("--offline", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--literal-continuations",
        action="store_true",
        help="separate compatibility run on identical, AST-checked literal spellings",
    )
    mode.add_argument(
        "--python3-print",
        action="store_true",
        help="supply a Codon module for Python 3's unused print_function future import",
    )
    mode.add_argument(
        "--argument-values",
        action="store_true",
        help="project tagged Codon argparse fields on a separate, recorded copy",
    )
    mode.add_argument(
        "--path-walk",
        action="store_true",
        help="use Codon Path.walk on a separate copy of the gRPC checks",
    )
    mode.add_argument(
        "--native-apis",
        action="store_true",
        help="project a limited set of missing APIs on a separate, recorded copy",
    )
    parser.add_argument("--only", nargs="+", choices=[s["name"] for s in specs])
    parser.add_argument(
        "--build-only", action="store_true", help="only probe Codon support"
    )
    parser.add_argument(
        "--codon-builds",
        type=Path,
        help="save or reuse Codon executables and build diagnostics in a trusted local directory",
    )
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--samples", type=int, default=6)
    parser.add_argument(
        "--timeout",
        type=int,
        default=60,
        help="wall time limit in seconds per process for all three engines",
    )
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if args.timeout <= 0:
        parser.error("use a positive timeout")
    if args.native_apis and (not args.only or set(args.only) - API_CASES):
        parser.error(
            "--native-apis requires --only with " + ", ".join(sorted(API_CASES))
        )
    if args.path_walk and (
        not args.only
        or set(args.only)
        - {"grpc-tracers", "grpc-includes", "grpc-banned", "grpc-deprecated"}
    ):
        parser.error("--path-walk requires --only with the gRPC directory checks")
    if (
        args.literal_continuations or args.python3_print or args.argument_values
    ) and not args.only:
        parser.error("use --only to select the scripts for the compatibility run")
    args.link_flags = link_flags(args, parser)
    if args.output.exists() or args.samples < 6 or args.samples % 6:
        parser.error("choose a new output file and a positive multiple of six samples")
    os.environ.pop("IMREFLAGS", None)
    os.environ.pop("IMRE_ENCODED_FLAGS", None)
    os.environ.pop("CODON_PATH", None)
    os.environ["CODON_PYTHON"] = "/nonexistent/imre-native-codon-libpython.so"
    for key in ("codon", "compiler", "runtime"):
        setattr(args, key, getattr(args, key).resolve(strict=True))
    args.clang = suite.executable(args.clang)
    cache = suite.Cache(args.cache.resolve(), args.offline)
    report = {
        "revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=suite.HERE, text=True
        ).strip(),
        "cpu": suite.pin_cpu(args.cpu),
        "platform": platform.platform(),
        "python": sys.version,
        "complete": False,
        "selected": [
            s["name"] for s in specs if not args.only or s["name"] in args.only
        ],
        "python3_print": args.python3_print,
        "argument_values": args.argument_values,
        "path_walk": args.path_walk,
        "native_apis": args.native_apis,
        "build_only": args.build_only,
        "literal_continuations": args.literal_continuations,
        "imre_link_flags": args.link_flags,
        "timeout_seconds": args.timeout,
        "sample_orders": [
            suite.engine_order(("cpython", "imre", "codon"), n)
            for n in range(args.samples)
        ],
        "timing": "Fresh-process wall time, one discarded warmup, balanced permutations",
        "sha256": {
            str(p): suite.sha256(p)
            for p in (
                args.compiler,
                args.runtime,
                args.codon,
                Path(__file__),
                suite.HERE / "run.py",
                *suite.HERE.glob("*.toml"),
                *(args.codon.parent.parent / "lib/codon").glob("libcodon*.so"),
            )
        },
        "scripts": {},
    }
    if args.lto_linker:
        report["sha256"][str(args.lto_linker)] = suite.sha256(args.lto_linker)
    if args.codon_builds:
        args.codon_identity = codon_identity(args, report["sha256"])
        report["codon_builds"] = args.codon_identity
    args.output.parent.mkdir(exist_ok=True, parents=True)
    for spec in specs:
        name = spec["name"]
        if args.only and name not in args.only:
            continue
        with script_workspace(args.codon_builds, name) as work:
            row = measure(spec, args, work, cache)
        report["scripts"][name] = row
        print(
            name,
            row["codon"]["returncode"],
            [c.get("median_ns", c.get("excluded")) for c in row.get("cases", [])],
            flush=True,
        )
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    report["complete"] = True
    args.output.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
