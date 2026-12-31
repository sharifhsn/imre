"""Check the limited source and library adapters used for Codon comparisons."""

import csv
import io
import os
import re
import runpy
import tempfile
import unittest
from contextlib import chdir, redirect_stderr
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import codon_latency as latency
from codon_compare import (
    argument_checks,
    argument_values,
    directory_checks,
    measure,
    native_apis,
    normalize_continuations,
    path_walk,
    print_compatibility,
    reference_build,
    script_workspace,
)


class LayoutTests(unittest.TestCase):
    def test_fasta_accepts_only_the_checked_compiler_or_supported_python(self):
        original = "import sys\nassert sys.version_info[:2] >= (2, 4)\n"
        adapted = native_apis("galaxy-fasta", original)
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "test.py"
            script.write_text(adapted)
            runpy.run_path(str(script))
            script.write_text(adapted.removeprefix("import sys\n"))
            for micro in (8, 9):
                module = SimpleNamespace(
                    version=f"0.20.{micro} (Codon)",
                    version_info=SimpleNamespace(major=0, minor=20, micro=micro),
                )
                if micro == 9:
                    runpy.run_path(str(script), init_globals={"sys": module})
                else:
                    with self.assertRaises(AssertionError):
                        runpy.run_path(str(script), init_globals={"sys": module})
        with self.assertRaises(ValueError):
            native_apis("galaxy-fasta", original.replace("2, 4", "3, 8"))

    def test_filename_match_uses_pattern_first_and_checks_the_return_code(self):
        source = "import fnmatch\nif fnmatch.fnmatchcase(f, p):\n    return True\n"
        self.assertEqual(
            native_apis("wireshark-ignore", source),
            "from C import fnmatch(cobj, cobj, i32) -> i32\n"
            "if fnmatch(p.c_str(), f.c_str(), i32(0)) == i32(0):\n    return True\n",
        )
        with self.assertRaises(ValueError):
            native_apis("wireshark-ignore", source.replace("f, p", "p, f"))

    def test_palette_preserves_captures_on_each_line(self):
        pattern = r"^\$(\w+)_([1-5]):\s*(#\w+);$"
        source = f"re.compile('{pattern}')"
        adapted = native_apis("libadwaita-palette", source)
        self.assertEqual(adapted, f"re.compile(r'(?m){pattern}')")
        for line in (
            "$green_2: #7799ab;\n",
            "$pink_4:\t#529;",
            "$red_1: #fab;  \n",
            "$x_7: #fff;\n",
            "/* comment */\n",
        ):
            original = re.match(pattern, line)
            rewritten = re.match("(?m)" + pattern, line)
            if original is None:
                self.assertIsNone(rewritten)
            else:
                self.assertEqual(rewritten.regs, original.regs)
                self.assertEqual(rewritten.groups(), original.groups())
        with self.assertRaises(ValueError):
            native_apis("libadwaita-palette", source.replace("[1-5]", "[0-9]"))

    def test_blender_multiline_keeps_matches_and_offsets(self):
        source = r"""import re
file_data = '# header\noption (WITH_FIRST "x")\n# option (WITH_SKIP "y")\n  option(WITH_NEXT "z")'
found = []
for m in re.finditer(r"^\s*option\s*\(\s*(WITH_[a-zA-Z0-9_]+)\s+(\")", file_data, re.MULTILINE):
    found.append((m.group(1), file_data[m.span(2)[1]], m.span()))
"""
        adapted = native_apis("blender-cmake", source)
        self.assertIn("(?m)^", adapted)
        self.assertNotIn("re.MULTILINE", adapted)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "options.py"
            path.write_text(source)
            original = runpy.run_path(str(path))["found"]
            self.assertEqual([row[1] for row in original], ["x", "z"])
            path.write_text(adapted)
            self.assertEqual(runpy.run_path(str(path))["found"], original)
        for token in ("^", "re.MULTILINE"):
            with self.assertRaises(ValueError):
                native_apis("blender-cmake", source.replace(token, ""))

    def test_blender_flushes_before_process_exit(self):
        source = """def main():
    data = bytes(data_as_list)
    size = fpout.write(data)
    return size
"""
        result = native_apis("blender-bytes", source)
        self.assertIn("if value < 0 or value > 255:", result)
        self.assertIn("size = fpout.write(data)\n    fpout.close()", result)
        self.assertLess(result.index("fpin.close()"), result.index("return size"))
        with self.assertRaises(ValueError):
            native_apis("blender-bytes", source.replace("fpout", "out"))

    def test_rom_dates_are_little_endian_including_partial_words(self):
        import textwrap

        original = """import os
import posixpath
from textwrap import indent
def condition(date_str):
    r = []
    for i in range(0, len(date_str), 4):
        r.append(int.from_bytes(bytes(date_str[i : i + 4], 'utf-8'), 'little'))
    return r

def render(roms, target):
    folder = os.getenv('ESP_ROM_ELF_DIR')
    for i, k in enumerate(roms[target], 1):
        yield posixpath.join(folder, str(k["rev"])), k['build_date_str_addr'], k['build_date_str'], k["build_date_str"]
"""
        adapted = native_apis("esp-rom", original)
        with tempfile.TemporaryDirectory() as directory:
            script = Path(directory) / "rom.py"
            script.write_text(original)
            reference = runpy.run_path(str(script))
            script.write_text(adapted)
            candidate = runpy.run_path(str(script))
        for n in range(13):
            date = "Oct 25 2019!"[:n]
            self.assertEqual(candidate["condition"](date), reference["condition"](date))
        text = "if x\n  \n\n  symbol π\r\nend"
        self.assertEqual(candidate["indent"](text, "  "), textwrap.indent(text, "  "))
        self.assertIn('k["rev"].as_int()', adapted)
        self.assertEqual(adapted.count(".as_str()"), 3)
        for token in ("little", "from textwrap import indent", "posixpath.join"):
            with self.subTest(token=token), self.assertRaises(ValueError):
                native_apis("esp-rom", original.replace(token, "other"))

    def test_split_preserves_warning_and_ordered_writes(self):
        original = '''"""Split a manifest."""
import logging
from pathlib import Path
def main(parser):
    parser.description = __doc__
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(levelname)s: %(message)s")
    assert args.key_file == Path("keys") and args.lengths == Path("lengths")
    assert str(args.key_file) == "keys"
    keys = ["one", "two"]
    missing = 1
    if missing:
        logging.warning(
            "%d of %d keys have no length in %s; they count as the median",
            missing,
            len(keys),
            args.lengths,
        )
    assert len(args.outputs) == len(keys)
    assert args.outputs[0] != args.outputs[1]
    lines_of_part = [[] for _ in args.outputs]
    lines_of_part[1].extend(["A\\n", "B\\n"])
    for path, part_lines in zip(args.outputs, lines_of_part):
        with path.open("w", encoding="utf-8") as f:
            f.writelines(part_lines)
'''
        adapted = native_apis("espnet-split", original)

        def path(value):
            return SimpleNamespace(as_type=lambda kind: kind(value))

        args = SimpleNamespace(
            key_file=path("keys"),
            lengths=path("lengths"),
            outputs=SimpleNamespace(values=lambda: [path("left"), path("right")]),
        )
        parser = SimpleNamespace(parse_args=lambda: args)
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            script = Path("split.py")
            script.write_text(adapted)
            with redirect_stderr(io.StringIO()) as capture:
                runpy.run_path(str(script))["main"](parser)
            self.assertEqual(parser.description, "Split a manifest.")
            self.assertEqual(Path("left").read_bytes(), b"")
            self.assertEqual(Path("right").read_text(), "A\nB\n")
            self.assertEqual(
                capture.getvalue(),
                "WARNING: 1 of 2 keys have no length in lengths; they count as the median\n",
            )
        for token in ("args.outputs[1]", "args.lengths,", "f.writelines(part_lines)"):
            with self.subTest(token=token), self.assertRaises(ValueError):
                native_apis("espnet-split", original.replace(token, "other"))

    def test_json_adapters_keep_existing_maps_and_distinguish_null(self):
        source = """from __future__ import annotations
from collections.abc import Sequence
def main(argv: Sequence[str]):
    if value is not None:
        merged[key] = value
"""
        adapted = native_apis("bazel-lock", source)
        self.assertIn("if not value.is_null():", adapted)
        self.assertIn("merged[key] = value", adapted)
        compile(adapted, "<merge>", "exec")
        for name, check in (
            ("uv-checksums", "if artifact is None:"),
            ("ruff-checksums", 'if artifact["kind"] != "executable-zip":'),
        ):
            with self.subTest(name=name):
                script = f"""from __future__ import annotations
parser.add_argument("--manifest", type=Path, required=True)
def patch_manifest():
    manifest = json.loads(args.manifest.read_text())
    artifacts: dict[str, dict] = manifest["artifacts"]
    for artifact in artifacts.values():
        {check}
            continue
        artifact.setdefault("checksums", {{}})["sha256"] = checksum
"""
                adapted = native_apis(name, script)
                self.assertIn('if "checksums" not in artifact:', adapted)
                self.assertIn('artifact["checksums"]["sha256"] = checksum', adapted)
                self.assertIn("args.manifest.as_type(Path)", adapted)
                compile(adapted, "<checksums>", "exec")
                with self.assertRaises(ValueError):
                    native_apis(name, script.replace("setdefault", "get"))

    def test_registry_input_preserves_csv_quoting_and_record_boundaries(self):
        source = native_apis("systemd", "from csv import reader")
        with tempfile.TemporaryDirectory() as directory:
            check = Path(directory) / "reader.py"
            check.write_text(source)
            reader = runpy.run_path(str(check))["reader"]
        for data in (
            "",
            ",",
            "a,b,\r\n\n,c\r\r",
            'a,"b,c","""",δ\r\n"brisé\r\n東京",z\n',
            '"At ""sea""",x,y\r\nx,"",z,',
            'normal"quote,"open',
        ):
            with self.subTest(data=data):
                self.assertEqual(
                    list(reader(io.StringIO(data, newline=""))),
                    list(csv.reader(io.StringIO(data, newline=""))),
                )

    def test_gpu_file_and_usage_adapters(self):
        copy = '''"""Usage: copy a header."""
import os, sys, shutil
OUTPUT = "source"
src_copy = "copy"
shutil.copyfile(OUTPUT, src_copy)
usage = __doc__
'''
        log = """import sys
import logging
logger = logging.getLogger("opencl-embed-kernel")
def main():
    logging.basicConfig(level=logging.INFO)
    logger.info("usage")
main()
"""
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            path = Path("check.py")
            data = b"\0a\r\n\xff"
            Path("source").write_bytes(data)
            path.write_text(native_apis("harfbuzz", copy))
            result = runpy.run_path(str(path))
            self.assertEqual(result["usage"], "Usage: copy a header.")
            self.assertEqual(Path("copy").read_bytes(), data)
            path.write_text(native_apis("llama.cpp", log))
            with redirect_stderr(io.StringIO()) as capture:
                runpy.run_path(str(path))
            self.assertEqual(capture.getvalue(), "INFO:opencl-embed-kernel:usage\n")

    def test_artifacts_and_sarif_require_the_declared_projections(self):
        copy = """import shutil
parser.add_argument("destination", type=Path)
destination = args.destination
shutil.copyfile(source, destination)
"""
        adapted = native_apis("duckdb-extensions", copy)
        self.assertIn("args.destination.as_type(Path)", adapted)
        self.assertIn("destination.write_bytes(source.read_bytes())", adapted)
        check = """for run in s.get('runs', []):
    rules_metadata = run['tool']['driver']['rules']
    if not rules_metadata:
        rules_metadata = run['tool']['extensions'][0]['rules']
    for res in run.get('results', []):
        try:
            rule_level = rules_metadata[rule_index]
        except IndexError as e:
            print(e, rule_index, len(rules_metadata))
        if rule_level == 'error':
            break
"""
        adapted = native_apis("lwip-sarif", check)
        self.assertIn("rules_metadata[rule_index.as_int()]", adapted)
        self.assertIn("except IndexError as e:", adapted)
        self.assertIn("if rule_level.as_str() == 'error':", adapted)
        compile(adapted, "<sarif>", "exec")
        for name in (
            "duckdb-extensions",
            "harfbuzz",
            "llama.cpp",
            "lwip-sarif",
            "systemd",
        ):
            with self.assertRaises(ValueError):
                native_apis(name, "pass")

    def test_latency_mode_binds_probes_cache_and_runs(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            source = work / "main.py"
            source.write_text("print(1)\n")
            args = SimpleNamespace(
                compiler="imre",
                runtime="lib",
                codon=work / "bin" / "codon",
                codon_builds=work / "cache",
                timeout=10,
            )
            spec = {"name": "probe", "sha256": "input"}
            inputs = dict.fromkeys(latency.ENGINES, source.read_bytes())

            def probe():
                args.codon_identity = latency.codon_identity(
                    args, {str(args.codon): "cc"}
                )
                return reference_build(
                    args, spec, source, source, work, None, work / "out"
                )

            failure = {"returncode": 1, "diagnostic": ["missing import"]}
            for quick, mode in ((False, "-release"), (True, "-release-quick")):
                with self.subTest(quick=quick):
                    args.codon_quick = quick
                    if quick:
                        with self.assertRaisesRegex(ValueError, "stale"):
                            probe()
                        args.codon_builds = work / "quick"
                    flags = [mode, "-numerics=py"]
                    with patch("codon_compare.build", return_value=failure) as build:
                        self.assertFalse(probe()["reused"])
                        self.assertTrue(probe()["reused"])
                        build.assert_called_once()
                        self.assertEqual(build.call_args.args[0][2:4], flags)
                        self.assertEqual(args.codon_identity["flags"], flags)

                    with patch.object(
                        latency.suite, "measure_latency", return_value={"cold_run": [1]}
                    ) as measure:
                        latency.run_round(
                            args, object(), work, source, inputs, ["codon", "imre"]
                        )
                        self.assertEqual(measure.call_args_list[0].args[4], flags)
                        self.assertEqual(
                            measure.call_args_list[1].args[4],
                            ["--quiet", "--opt-level", "3", "--runtime", "lib"],
                        )

    def test_latency_restores_source_on_second_engine_failure(self):
        seen = []

        def observe(args, job, work, source, flags, **kwargs):
            seen.append((args.compiler, source.read_bytes()))
            if args.compiler == "imre":
                source.write_bytes(b"uncommitted edit")
                raise RuntimeError("failed validation")
            return {"cold_run": [100]}

        with tempfile.TemporaryDirectory() as folder:
            args = SimpleNamespace(
                compiler="imre", codon="codon", runtime="lib", timeout=10
            )
            work = Path(folder)
            source = work / "entry.py"
            inputs = {"imre": b"original", "codon": b"adapted"}
            source.write_bytes(inputs["imre"])
            with (
                patch.object(latency.suite, "measure_latency", observe),
                self.assertRaisesRegex(RuntimeError, "failed validation"),
            ):
                latency.run_round(
                    args, object(), work, source, inputs, ["codon", "imre"]
                )
            self.assertEqual(seen, [("codon", b"adapted"), ("imre", b"original")])
            self.assertEqual(source.read_bytes(), b"original")

    def test_native_text_calls_preserve_contents_and_slices(self):
        sources = {
            "cmake": """with open("result", "w") as f:
    if not f:
        raise ValueError
    newlines = ["a", "b\\n", "c"]
    f.writelines(newlines)
""",
            "galaxy-length": """import sys
keep_first_char = None
with open("result", "w") as f:
    f.write(":abc"[1:keep_first_char])
""",
            "verkko": """cut_nodes = {"a", "b"}
nodes = ["a", "a", "c"]
with open("result", "w") as f:
    f.write(str(len(cut_nodes.intersection(nodes))))
""",
        }
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            path = Path("check.py")
            output = Path("result")
            for name, source in sources.items():
                with self.subTest(name=name):
                    path.write_text(source)
                    runpy.run_path(str(path))
                    before = output.read_bytes()
                    output.unlink()
                    path.write_text(native_apis(name, source))
                    if name == "cmake":
                        self.assertIn("f.write(_line)\n    f.close()", path.read_text())
                    runpy.run_path(str(path))
                    self.assertEqual(output.read_bytes(), before)
                    with self.assertRaises(ValueError):
                        native_apis(name, "pass")
        with self.assertRaises(ValueError):
            native_apis("other", "pass")

    def test_directory_adapter_keeps_captures_and_file_contents(self):
        source = """import os
import re
pattern = re.compile(r"([a-z]+):([0-9]+)")
text = "a:12 b:9"
rows = pattern.findall(text)
fpath = "updated"
output = ["abc", "d\\n", "e"]
for root, dirs, files in os.walk("."):
    open(fpath, "w").writelines(output)
"""
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            path = Path("check.py")
            path.write_text(directory_checks(source))
            self.assertIn("finditer(text)", path.read_text())
            self.assertNotIn(".writelines(", path.read_text())
            result = runpy.run_path(str(path))
            self.assertEqual(result["rows"], [("a", "12"), ("b", "9")])
            self.assertEqual(Path("updated").read_bytes(), b"abcd\ne")

    def test_path_adapter_preserves_relative_roots_and_traversal(self):
        source = 'import os\nrows = list(os.walk("."))\nsub = list(os.walk("src"))\n'
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            Path("src/sub").mkdir(parents=True)
            Path("src/sub/file.txt").touch()
            Path("check.py").write_text(path_walk(source))
            result = runpy.run_path("check.py")
            self.assertEqual(result["rows"], list(os.walk(".")))
            self.assertEqual(result["sub"], list(os.walk("src")))
        for other in ("os.walk('.', topdown=False)", "os.walk(*roots)", "'os.walk('"):
            with self.assertRaisesRegex(ValueError, "simple os.walk"):
                path_walk(other)

    def test_both_binaries_keep_the_scripts_relative_checkout(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            pin = work / "pin"
            pin.write_text("print(1)\n")
            args = SimpleNamespace(
                codon_builds=None,
                python3_print=False,
                literal_continuations=False,
                argument_values=False,
                path_walk=False,
                native_apis=False,
                codon="codon",
                compiler="imre",
                runtime="rt",
                clang="clang",
                link_flags=[],
                build_only=False,
                samples=6,
                timeout=60,
            )
            spec = {
                "in_tree": True,
                "source": "org/repo/rev/tools/checks/app.py",
                "sha256": "test",
            }
            commands = []
            observed = []
            job = SimpleNamespace(name="demo", outputs={}, checks=[])

            def capture(command, cwd, **kwargs):
                commands.append(command)
                command[-1].write_text(command[0])
                return {"returncode": 0}

            def invoke(job, command, work, **kwargs):
                folder = work / "tools/checks"
                self.assertEqual(
                    {f.name for f in folder.iterdir()}, {"app.py", "native"}
                )
                if len(command) == 1:
                    self.assertEqual(command, [folder / "native"])
                    observed.append(command[0].read_text())
                return 123

            with (
                patch("codon_compare.build", side_effect=capture),
                patch("codon_compare.suite.workloads.prepare", return_value=[job]),
                patch("codon_compare.suite.invoke", side_effect=invoke),
            ):
                measure(
                    dict(spec, name="demo"),
                    args,
                    work,
                    SimpleNamespace(raw=lambda *_: pin),
                )
            self.assertEqual(
                [cmd[-1].parent for cmd in commands], [work / "tools/checks"] * 2
            )
            self.assertEqual(observed.count("imre"), 7)
            self.assertEqual(observed.count("codon"), 7)

    def test_embedded_path_matches_the_fresh_workspace(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            entry = base / "adapted.py"
            entry.write_text("print(__file__, 'adapted')\n")
            args = SimpleNamespace(
                codon="codon", codon_builds=base / "cache", codon_identity={}
            )
            spec = {"name": "case", "sha256": "pinned"}

            def compile_at_path(command, cwd, **_):
                source = command[-3]
                self.assertEqual(source, cwd / "original.py")
                self.assertEqual(source.read_bytes(), entry.read_bytes())
                command[-1].write_text(str(source))
                return {"returncode": 0}

            def run(work):
                script, binary = work / "original.py", work / "binary"
                script.write_text("print(__file__)\n")
                try:
                    result = reference_build(
                        args, spec, script, entry, work, None, binary
                    )
                finally:
                    self.assertEqual(script.read_text(), "print(__file__)\n")
                self.assertEqual(binary.read_text(), str(script))
                return result["reused"]

            with patch("codon_compare.build", side_effect=compile_at_path) as build:
                for reused in (False, True):
                    with script_workspace(args.codon_builds, "case") as work:
                        self.assertEqual(list(work.iterdir()), [])
                        self.assertEqual(run(work), reused)
                    self.assertFalse(work.exists())
                build.assert_called_once()
                with self.assertRaisesRegex(ValueError, "stale"):
                    run(base)
            args.codon_builds = None
            with (
                patch("codon_compare.build", side_effect=OSError),
                self.assertRaises(OSError),
            ):
                run(base)

    def test_workspace_leaves_existing_directories_untouched(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with script_workspace(root, "case") as work:
                marker = work / "data"
                marker.touch()
                with self.assertRaises(FileExistsError), script_workspace(root, "case"):
                    self.fail("workspace was already in use")
                self.assertTrue(marker.exists())

    def test_reuse_requires_matching_inputs_compiler_and_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            script, binary = work / "main.py", work / "binary"
            script.write_text("print(1)\n")
            args = SimpleNamespace(
                codon="codon",
                codon_builds=work / "saved",
                codon_identity={"compiler": "a"},
            )
            spec = {"name": "case", "sha256": "pinned"}

            def get():
                return reference_build(args, spec, script, script, work, None, binary)

            binary.write_bytes(b"native")
            with patch(
                "codon_compare.build", return_value={"returncode": 0}
            ) as compiler:
                self.assertFalse(get()["reused"])
                binary.unlink()
                self.assertTrue(get()["reused"])
                self.assertEqual(binary.read_bytes(), b"native")
                compiler.assert_called_once()
            script.write_text("print(2)\n")
            with self.assertRaisesRegex(ValueError, "stale"):
                get()
            script.write_text("print(1)\n")
            args.codon_identity["compiler"] = "b"
            with self.assertRaisesRegex(ValueError, "stale"):
                get()
            args.codon_identity["compiler"] = "a"
            (args.codon_builds / "case/codon").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "changed"):
                get()

            spec["name"] = "error"
            failure = {"returncode": 1, "diagnostic": ["missing import"]}
            with patch("codon_compare.build", return_value=failure) as compiler:
                self.assertFalse(get()["reused"])
                self.assertEqual(get()["diagnostic"], failure["diagnostic"])
                compiler.assert_called_once()


class ArgumentTests(unittest.TestCase):
    def test_project_declared_fields_and_keep_original_parsing(self):
        source = '''"""Help for café."""
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("file", nargs="+")
parser.add_argument("-d", "--max-depth", type=int)
parser.add_argument("-o", dest="directory", type=pathlib.Path)
parser.add_argument("name")
args = parser.parse_args()
print(f"é{args.directory}", args.name, args.max_depth, args.file)
'''
        projected = argument_values(source)
        self.assertIn("description='Help for café.'", projected)
        self.assertIn('parser.add_argument("-d", "--max-depth", type=int)', projected)
        self.assertIn('f"é{args.directory.as_type(pathlib.Path)}"', projected)
        self.assertIn("args.name.as_str(), args.max_depth.as_int()", projected)
        self.assertIn("[v.as_str() for v in args.file.values()]", projected)
        compile(projected, "<staged>", "exec")

    def test_argument_adapters_keep_all_groups_items_and_per_line_writes(self):
        source = """parser.add_argument("output")
def emit(version_match, output_lines, node_i, node_j):
    node_id_to_neighborsIds_dict = dict()
    node_id_to_neighborsIds_dict[node_i] = set()
    node_id_to_neighborsIds_dict[node_i].add(node_j)
    open(args.output, "w").writelines(output_lines)
    return version_match.groups()
"""
        projected = argument_checks(source)
        self.assertIn("dict[int, set[int]]", projected)
        self.assertIn("= set[int]()", projected)
        self.assertIn("for component in version_match.groups()", projected)
        self.assertIn('with open(args.output.as_str(), "w") as stream:', projected)
        self.assertIn("for item in output_lines:", projected)
        self.assertIn("stream.write(item)", projected)
        compile(projected, "<staged>", "exec")

    def test_reject_undeclared_duplicate_and_mutable_arguments(self):
        header = 'parser.add_argument("file")\n'
        for source in (
            "print(args.output)",
            "args.file = 1",
            header,
            'parser.add_argument("-x", action="store_true")',
            'parser.add_argument("n", type=float)',
            'parser.add_argument("names", nargs="?")',
            "__doc__ = 'rewritten'",
        ):
            with self.subTest(source=source), self.assertRaises(ValueError):
                argument_values(header + source + "\nprint(args.file)\n")


class LiteralTests(unittest.TestCase):
    def test_print_import_must_be_unused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "example.py"
            default = "from __future__ import print_function\n"
            for source in (
                default + "print(print_function)\n",
                "from __future__ import print_function as f\n",
                "from __future__ import annotations\n",
                "print(1)\n",
            ):
                script.write_text(source)
                with self.assertRaises(ValueError):
                    print_compatibility(script, root)
            script.write_text(default + "print(1)\n")
            environment = print_compatibility(script, root)
            self.assertEqual(environment["CODON_PATH"], directory)
            self.assertEqual(
                (root / "__future__.codon").read_text(), "print_function = True\n"
            )
            self.assertEqual(script.read_text(), default + "print(1)\n")

    def test_leading_continuation(self):
        with tempfile.TemporaryDirectory() as directory:
            script = Path(directory) / "example.py"
            script.write_text('x = """\\\nfirst\nsecond"""\n', encoding="utf-8")
            self.assertEqual(normalize_continuations(script), 1)
            self.assertEqual(script.read_text(), 'x = """first\nsecond"""\n')

    def test_refuse_changed_values_or_no_edit(self):
        with tempfile.TemporaryDirectory() as directory:
            script = Path(directory) / "example.py"
            for source in ('x = r"""\\\nkeep"""\n', 'x = "regular"\n'):
                script.write_text(source, encoding="utf-8")
                with self.assertRaises(ValueError):
                    normalize_continuations(script)
                self.assertEqual(script.read_text(), source)
