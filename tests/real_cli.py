"""Compare independently built CLIs with pinned CPython. See docs/real-cli.md."""

import argparse
import ast
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import sysconfig
import tempfile
import zipfile

WHEELS = {
    "black-26.12.0": "d32b0d93fc87c254d8e6697eb17d1704ccd15447694f1391b2c27795de7c6192",
    "click-8.5.1": "8bb5376d2006950386f8c6427613334a2acadc5f559cb80e638d00b4df957e37",
    "mypy_extensions-1.2.0": "993e7a20aa5671eb41a7132cf555af30062da99729601601b9a8382b11cae768",
    "packaging-26.4": "81383611a09c1bc0b08b76e0fd5829d7c6824c65b27a6aee339da133f4233ea2",
    "pathspec-1.1.1": "a00ce642f577bf7f473932318056212bc4f8bfdf53128c78bbd5af0b9b20b189",
    "platformdirs-4.16.0": "b1e850499b77dd0c1d949a34c72f54efa964c59e66eb94bcc9ea05ceeb33dc18",
    "pytokens-0.4.1": "26cef14744a8385f35d0e095dc8b3a7583f6c953c2e3d269c7f82484bf5ad2de",
}
STDLIB = {
    "token.py": "61d4270311099c8a0c0b2e45fb363fd1c4e347a720bcc25f682b63dc28c34234",
    "tokenize.py": "65ba1bacdc42e768382208ff27f3001ee77d9d61aafba686c67652d22b84b330",
}

# CPython 3.14.5 CLI differential vectors. The fourth item is a file body, if any.
TOKENIZE = [
    ("stdin-empty", (), b"", None),
    ("stdin-assignment", (), b"a = 1", None),
    ("stdin-exact", ("-e",), b"x += (2 ** 3) // 4\n", None),
    ("stdin-unicode", ("--exact",), "π = 'λ'  # 世界\n".encode(), None),
    (
        "stdin-indent",
        (),
        b"def f(x):\n    if x:\n        return x * x\n    return 0\n",
        None,
    ),
    ("stdin-multiline", (), b"values = (1,\n    2,  # two\n    3)\n", None),
    ("stdin-eof-statement", (), b"x=1\nprint(\n", None),
    ("stdin-eof-string", (), b"value = '''oops\n", None),
    ("stdin-dedent", (), b"if True:\n    pass\n  pass\n", None),
    ("file-simple", ("source.py",), b"", b"a = 1"),
    ("file-exact", ("-e", "source.py"), b"", b"a = 1"),
    ("file-long-exact", ("--exact", "source.py"), b"", b"a = 1"),
    ("file-empty", ("source.py",), b"", b""),
    ("file-bom", ("source.py",), b"", b"\xef\xbb\xbfx = 'yes'\n"),
    ("file-latin1", ("source.py",), b"", b"# coding: latin-1\nname = 'caf\xe9'\n"),
    ("file-eof", ("source.py",), b"", b"x=1\nprint(\n"),
    ("file-missing", ("absent.py",), b"", None),
    ("unknown-flag", ("--unknown",), b"", None),
    ("help", ("--help",), b"", None),
]
EXTRA = [
    ("file-unknown-encoding", ("source.py",), b"", b"# coding: not-found\nx=1\n"),
    ("file-bom-conflict", ("source.py",), b"", b"\xef\xbb\xbf# coding: latin-1\n"),
    ("file-invalid-utf8", ("source.py",), b"", b"print('\xff')\n"),
    ("file-crlf", ("source.py",), b"", b"if True:\r\n    pass\r\n"),
    (
        "file-shebang-latin",
        ("source.py",),
        b"",
        b"#!/usr/bin/python\n# coding=iso-8859-1\nprint('\xe0')\n",
    ),
    ("file-dedent", ("source.py",), b"", b"if True:\n    pass\n  pass\n"),
    ("stdin-f-string", ("--exact",), b"v = f'{name!r:>10}'\n", None),
    ("stdin-t-string", ("--exact",), b"v = t'{name!r:>10}'\n", None),
    ("stdin-numbers", (), b"k = 0x2_F + 0b010 + 3.2e-10j\n", None),
    ("stdin-walrus", ("-e",), b"if (x := 14) > 2:\n    y @= x\n", None),
    ("extra-args", ("source.py", "second.py"), b"", b"a = 1"),
    ("stdin-comment", (), b"# only text", None),
]
CLICK = [
    ("help", ("--help",), b"", None),
    ("named", ("--name", "Ada"), b"", None),
    ("repeated", ("--name=Δ", "--count=3"), b"", None),
    ("interactive", ("--count=2",), b"Click\n", None),
    ("abort", (), b"", None),
    ("missing-value", ("--name",), b"", None),
    ("invalid-count", ("--name", "test", "--count=invalid"), b"", None),
    ("unknown", ("--none",), b"", None),
    ("zero", ("--name", "x", "--count", "0"), b"", None),
]
BLACK = [
    ("help", ("--help",), b"", None),
    ("version", ("--version",), b"", None),
    ("code", ("-c", "x= [ 1,2,3 ]"), b"", None),
    ("stdin", ("-q", "-"), b"print(  1+2)\n", None),
    (
        "short-lines",
        ("-q", "--line-length", "15", "-"),
        b"things = [1, 2, 3, 4, 5]\n",
        None,
    ),
    ("check-clean", ("--check", "source.py"), b"", b"x = 42\n"),
    ("check-dirty", ("--check", "source.py"), b"", b"x=42\n"),
    ("rewrite", ("source.py",), b"", b"x=42\n"),
    ("syntax-error", ("-q", "-"), b"if :\n    pass\n", None),
    ("invalid-option", ("--unknown",), b"", None),
]

# Reject a broken reference environment even if the two programs fail identically.
ERRORS = {
    "tokenize": {
        1: {
            "stdin-eof-statement",
            "stdin-eof-string",
            "stdin-dedent",
            "file-eof",
            "file-missing",
            "file-unknown-encoding",
            "file-bom-conflict",
            "file-invalid-utf8",
            "file-dedent",
        },
        2: {"unknown-flag", "extra-args"},
    },
    "click-sentinel": {},
    "click-context": {},
    "click-parameters": {},
    "click-files": {},
    "click-options": {},
    "click-order": {},
    "click-guess": {},
    "click-streams": {},
    "click-io": {},
    "click-io-body": {},
    "click-find": {},
    "click-find-body": {},
    "click-fixup": {},
    "click-fixup-body": {},
    "click-compat": {},
    "click-compat-body": {},
    "click-cache": {},
    "click-cache-body": {},
    "click-open": {},
    "click-open-body": {},
    "click-open-stream": {},
    "click-open-stream-body": {},
    "click-terminal": {},
    "click-terminal-body": {},
    "click-diagnostics": {},
    "click-diagnostics-modules": {},
    "click-diagnostics-body": {},
    "click-echo": {},
    "click-echo-modules": {},
    "click-wrap": {},
    "click-wrap-body": {},
    "click-truncate": {},
    "click-truncate-body": {},
    "click-mask": {},
    "click-mask-body": {},
    "click-hidden": {},
    "click-hidden-body": {},
    "click-prompt": {},
    "click-default": {},
    "click-invoke": {},
    "click-rows": {},
    "click-rows-body": {},
    "click-expand": {},
    "click-expand-body": {},
    "click-program-name": {},
    "click-program-name-body": {},
    "click-filename": {},
    "click-filename-body": {},
    "click-filename-escaped": {},
    "click-filename-escaped-body": {},
    "click-help-fields": {},
    "click-help-fields-body": {},
    "click-iter": {},
    "click-iter-body": {},
    "click-batch": {},
    "click-batch-body": {},
    "click-unpack": {},
    "click-unpack-body": {},
    "click-color": {},
    "click-color-body": {},
    "click-style": {},
    "click-style-body": {},
    "black-preview": {},
    "black-preview-body": {},
    "black-tree": {},
    "black-grammar": {},
    "packaging-specifiers": {},
    "black-mode": {},
    "black-mode-body": {},
    "mypy-decorators": {},
    "click": {1: {"abort"}, 2: {"missing-value", "invalid-count", "unknown"}},
    "black": {1: {"check-dirty"}, 2: {"invalid-option"}, 123: {"syntax-error"}},
}


def verified(path, digest):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Unexpected SHA-256 for {path}")
    return data


def install(root, wheels):
    wheelhouse = root / "wheels"
    wheelhouse.mkdir()
    for distribution, digest in WHEELS.items():
        wheel = f"{distribution}-py3-none-any.whl"
        (wheelhouse / wheel).write_bytes(verified(wheels / wheel, digest))
    site = root / "site"
    subprocess.run(
        [
            "uv",
            "pip",
            "install",
            "--python",
            sys.executable,
            "--offline",
            "--no-index",
            "--find-links",
            wheelhouse,
            "--target",
            site,
            "black==26.12.0",
        ],
        check=True,
        timeout=60,
    )
    # Click supplies no __main__.py. Its README ships an executable CLI in
    # the published package description. Extract that code block byte-for-byte.
    with zipfile.ZipFile(wheelhouse / "click-8.5.1-py3-none-any.whl") as archive:
        readme = archive.read("click-8.5.1.dist-info/METADATA")
    example = readme.split(b"```python\n", 1)[1].split(b"```", 1)[0]
    (root / "hello.py").write_bytes(example)
    return site


def isolated_core(site, component, name):
    # This component checks the exact function against a normal CPython
    # package import. Keep the full import as a separate native gate.
    source = (site / "click/core.py").read_text()
    module = ast.parse(source)
    imports = {
        "from __future__ import annotations",
        "import collections.abc as cabc",
        "import typing as t",
        'V = t.TypeVar("V")',
    }
    if name == "batch":
        imports.add("from itertools import repeat")
    declarations = [
        ast.get_source_segment(source, node)
        for node in module.body
        if isinstance(node, (ast.Import, ast.ImportFrom, ast.Assign))
    ]
    selected = [line for line in declarations if line in imports]
    assert set(selected) == imports and len(selected) == len(imports)
    [helper] = [
        node for node in module.body
        if isinstance(node, ast.FunctionDef) and node.name == name
    ]
    assert not helper.decorator_list
    package = component / "click"
    package.mkdir()
    (package / "__init__.py").write_text("")
    (package / "core.py").write_text(
        "\n".join([*selected, ast.get_source_segment(source, helper), ""])
    )


def isolated_io(
    site, component, *, find=False, fixup=False, compat=False, cache=False, opening=False,
    streams=False, terminal=False
):
    cache = cache or streams
    compat = compat or cache or terminal
    source = (site / "click/_compat.py").read_text()
    module = ast.parse(source)
    imports = {"from __future__ import annotations", "import typing as t"}
    names = {"_is_binary_reader", "_is_binary_writer"}
    if terminal:
        names.update({"_is_jupyter_kernel_output", "should_strip_ansi", "isatty"})
    if streams:
        imports.update({"import os", "from types import TracebackType"})
        names.update({"_wrap_io_open", "open_stream", "_AtomicFile"})
    if opening:
        imports.add("import os")
        names = {"_wrap_io_open"}
    if find or compat:
        imports.update({"import sys", "import codecs"})
        names.update({
            "_find_binary_reader", "_find_binary_writer", "_is_compat_stream_attr",
            "_is_compatible_text_stream", "_stream_is_misconfigured",
            "is_ascii_encoding", "get_best_encoding",
        })
    if fixup:
        names = {"_FixupStream"}
    if compat:
        imports.add("import io")
        names.update({
            "_make_text_stream", "_FixupStream", "_NonClosingTextIOWrapper",
            "_force_correct_text_stream", "_force_correct_text_reader",
            "_force_correct_text_writer",
        })
    if cache:
        imports.update({"import collections.abc as cabc", "from weakref import WeakKeyDictionary"})
        names.update({
            "get_binary_stdin", "get_binary_stdout", "get_binary_stderr",
            "get_text_stdin", "get_text_stdout", "get_text_stderr",
            "_make_cached_stream_func",
        })
    selected = [
        ast.get_source_segment(source, node)
        for node in module.body
        if isinstance(node, (ast.Import, ast.ImportFrom))
        and ast.get_source_segment(source, node) in imports
    ]
    helpers = [
        node for node in module.body
        if isinstance(node, (ast.FunctionDef, ast.ClassDef)) and node.name in names
    ]
    assert set(selected) == imports and len(selected) == len(imports)
    assert {node.name for node in helpers} == names and len(helpers) == len(names)
    assert not any(node.decorator_list for node in helpers)
    if cache:
        bindings = {
            "WIN", "_default_text_stdin", "_default_text_stdout", "_default_text_stderr",
            "binary_streams", "text_streams",
        }
        assignments = [
            node for node in module.body if isinstance(node, (ast.Assign, ast.AnnAssign))
            and any(isinstance(target, ast.Name) and target.id in bindings for target in (
                node.targets if isinstance(node, ast.Assign) else [node.target]
            ))
        ]
        assert len(assignments) == len(bindings)
        [platform] = [node for node in module.body if isinstance(node, ast.If)
                      and any(isinstance(fn, ast.FunctionDef) and fn.name == "_get_windows_console_stream"
                              for fn in node.orelse)]
        helpers = sorted([*helpers, *assignments, platform], key=lambda node: node.lineno)
    package = component / "click"
    package.mkdir()
    (package / "__init__.py").write_text("")
    selected.extend(ast.get_source_segment(source, node) for node in helpers)
    (package / "_compat.py").write_text("\n".join([*selected, ""]))


def preview_declarations(site):
    source = (site / "black/mode.py").read_text()
    module = ast.parse(source)
    [base] = [
        node for node in module.body
        if isinstance(node, ast.ImportFrom) and node.module == "enum"
    ]
    [preview] = [
        node for node in module.body
        if isinstance(node, ast.ClassDef) and node.name == "Preview"
    ]
    assert not preview.decorator_list
    names = [
        node.targets[0].id for node in preview.body
        if isinstance(node, ast.Assign)
        and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name)
    ]
    assert len(names) == 36
    return source, base, preview, names


def mode_entries(site, root):
    # Keep both source modules byte-identical. A separate empty package
    # initializer isolates Mode from Black's CLI and its unrelated imports.
    names = preview_declarations(site)[-1]
    cases = [(key, (key,), b"", None) for key in ("default", "preview", "unstable", "enabled", "opt-in")]
    driver = (Path(__file__).parent / "fixtures/real_cli/black_mode.py").read_text()
    assert driver.count("    # FEATURE CHECKS") == 1
    calls = "\n".join(
        f"    print(Preview.{name}.name, Preview.{name} in mode, Preview.{name} not in mode)"
        for name in names
    )
    entry = root / "entry" / "black_mode.py"
    entry.write_text(driver.replace("    # FEATURE CHECKS", calls))
    component = root / "mode"
    package = component / "black"
    package.mkdir(parents=True)
    (package / "__init__.py").touch()
    for filename in ("mode.py", "const.py"):
        shutil.copyfile(site / "black" / filename, package / filename)
    isolated = component / entry.name
    shutil.copyfile(entry, isolated)
    return entry, isolated, cases


def preview_entries(site, root):
    # Exercise every member. CPython always imports the installed module.
    # The isolated native comparison keeps the actual import and class text.
    source, base, preview, names = preview_declarations(site)
    calls = "".join(
        f"print(Preview.{name}.name, Preview.{name}.value, "
        f"Preview(Preview.{name}.value) is Preview.{name}, repr(Preview.{name}))\n"
        for name in names
    )
    entry = root / "entry" / "black_preview.py"
    entry.write_text("from black.mode import Preview\n" + calls)
    isolated = root / "preview" / entry.name
    isolated.parent.mkdir()
    isolated.write_text("\n".join([
        ast.get_source_segment(source, base),
        ast.get_source_segment(source, preview),
        calls,
    ]))
    return entry, isolated


def isolated_mask(site, package):
    source = (site / "click/termui.py").read_text()
    statements = [
        ast.get_source_segment(source, node)
        for node in ast.parse(source).body
        if (
            isinstance(node, (ast.Import, ast.ImportFrom))
            and ast.get_source_segment(source, node) in {"from __future__ import annotations", "import re"}
        ) or (
            isinstance(node, ast.Assign) and len(node.targets) == 1
            and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "_HIDDEN_INPUT_MASK"
        ) or (
            isinstance(node, ast.FunctionDef) and node.name == "_mask_hidden_input" and not node.decorator_list
        )
    ]
    assert len(statements) == 4
    assert statements[:2] == ["from __future__ import annotations", "import re"]
    assert statements[2].startswith("_HIDDEN_INPUT_MASK = ")
    assert statements[3].startswith("def _mask_hidden_input(")
    (package / "termui.py").write_text("\n".join([*statements, ""]))


def isolated_wrap(site, package):
    # Use the complete installed subclass, including its context manager
    # and overrides. Keep its dependency's original pattern and functions.
    shutil.copyfile(site / "click/_textwrap.py", package / "_textwrap.py")
    source = (site / "click/_compat.py").read_text()
    parts = []
    names = []
    for node in ast.parse(source).body:
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            if ast.get_source_segment(source, node) not in {"from __future__ import annotations", "import re"}:
                continue
        elif (isinstance(node, ast.Assign) and len(node.targets) == 1
              and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "_ansi_re"):
            names.append("_ansi_re")
        elif isinstance(node, ast.FunctionDef) and node.name in {"strip_ansi", "term_len"}:
            assert not node.decorator_list
            names.append(node.name)
        else:
            continue
        parts.append(ast.get_source_segment(source, node))
    assert parts[:2] == ["from __future__ import annotations", "import re"]
    assert len(parts) == 5 and names == ["_ansi_re", "strip_ansi", "term_len"]
    (package / "_compat.py").write_text("\n".join([*parts, ""]))


def isolated_color(site, entry, *, style=False):
    # Preserve Click's exact declarations, error translation, and helper.
    # The CPython comparison still imports the installed package normally.
    source = (site / "click/termui.py").read_text()
    module = ast.parse(source)
    [palette] = [
        node for node in module.body
        if isinstance(node, ast.Assign) and len(node.targets) == 1
        and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "_ansi_colors"
    ]
    [helper] = [
        node for node in module.body
        if isinstance(node, ast.FunctionDef) and node.name == "_interpret_color"
    ]
    assert not helper.decorator_list
    imports = [
        ast.get_source_segment(source, node)
        for node in module.body
        if (isinstance(node, ast.ImportFrom) and node.module in {"__future__", "gettext"})
        or (isinstance(node, ast.Import) and ast.get_source_segment(source, node) == "import sys")
    ]
    assert imports == [
        "from __future__ import annotations", "import sys", "from gettext import gettext as _"
    ]
    extra = []
    target = "_interpret_color"
    if style:
        [reset] = [
            node for node in module.body
            if isinstance(node, ast.Assign) and len(node.targets) == 1
            and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "_ansi_reset_all"
        ]
        [function] = [
            node for node in module.body
            if isinstance(node, ast.FunctionDef) and node.name == "style"
        ]
        assert not function.decorator_list
        [typing] = [
            node for node in module.body
            if isinstance(node, ast.Import) and ast.get_source_segment(source, node) == "import typing as t"
        ]
        imports.append(ast.get_source_segment(source, typing))
        extra = [ast.get_source_segment(source, node) for node in (reset, function)]
        target = "style"
    prefix = f"from click.termui import {target}\nimport sys\n"
    driver = entry.read_text()
    assert driver.startswith(prefix)
    return "\n".join([
        *imports,
        ast.get_source_segment(source, palette),
        ast.get_source_segment(source, helper),
        *extra,
        driver[len(prefix):],
    ])


def isolated_unpack(site, entry, component):
    # The helper body and sentinel module come directly from the pinned
    # wheel. Resolve the two relative imports from the isolated directory.
    source = (site / "click/parser.py").read_text()
    module = ast.parse(source)
    [helper] = [
        node for node in module.body
        if isinstance(node, ast.FunctionDef) and node.name == "_unpack_args"
    ]
    assert not helper.decorator_list
    imports = {
        "from __future__ import annotations",
        "import collections.abc as cabc",
        "import typing as t",
        "from collections import deque",
    }
    lines = [
        ast.get_source_segment(source, node)
        for node in module.body
        if isinstance(node, (ast.Import, ast.ImportFrom))
    ]
    selected = [line for line in lines if line in imports]
    assert set(selected) == imports and len(selected) == len(imports)
    assert "from ._utils import UNSET" in lines
    assert "    from ._utils import T_UNSET" in source.splitlines()
    shutil.copyfile(site / "click/_utils.py", component / "_utils.py")
    driver = entry.read_text()
    prefix = "from click.parser import _unpack_args\n"
    assert driver.startswith(prefix)
    return "\n".join([
        *selected,
        "from _utils import UNSET",
        "if t.TYPE_CHECKING:",
        "    from _utils import T_UNSET",
        ast.get_source_segment(source, helper),
        driver[len(prefix):],
    ])


def run(cmd, case, root, env):
    _, args, data, source = case
    with tempfile.TemporaryDirectory(dir=root) as temp:
        work = Path(temp)
        file = work / "source.py"
        if case[0].startswith("expand-"):
            tree = work / "tree"
            (tree / "sub/nested").mkdir(parents=True)
            (tree / ".private").mkdir()
            for name in (
                "one.txt", "other.md", ".hidden", "中.py", "[abc", "sub/two.txt",
                "sub/.hidden2", "sub/nested/three.txt", ".private/four.txt",
            ):
                (tree / name).touch()
            (tree / "link").symlink_to("sub", target_is_directory=True)
            (tree / "broken").symlink_to("absent")
        if source is not None:
            file.write_bytes(source)
            if case[0] in {"atomic-replace", "atomic-binary", "atomic-update"}:
                # Group write permission must survive a more restrictive umask.
                file.chmod(0o664)
        result = subprocess.run(
            [*cmd, *args],
            cwd=work,
            timeout=30,
            capture_output=True,
            input=data,
            # A prompt must never read the developer's controlling terminal.
            start_new_session=case[0].startswith("hidden-"),
            env=env | {"HOME": temp, "BLACK_CACHE_DIR": str(work / "cache")},
            umask=0o077 if case[0].startswith("atomic-") else -1,
        )
        return (
            result.returncode,
            result.stdout,
            result.stderr,
            file.read_bytes() if file.is_file() else None,
            file.stat().st_mode & 0o7777 if file.is_file() else None,
            sorted(p.name for p in work.glob(".__atomic-write*")),
        )


def compare(options, name, src, cases, root, stdlib, site, reference=None):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("IMRE", "PYTHON", "BLACK_", "CLICK_"))
    }
    env.update(
        LC_ALL="C.UTF-8",
        NO_COLOR="1",
        COLUMNS="80",
        PYTHONHASHSEED="0",
        PYTHON_COLORS="0",
    )
    python = env | {"PYTHONPATH": str(site)} if site else env
    references = []
    for case in cases:
        want = run([sys.executable, "-BSP", reference or src], case, root, python)
        expected = next(
            (status for status, group in ERRORS[name].items() if case[0] in group), 0
        )
        if want[0] != expected:
            raise AssertionError(
                f"CPython {name} {case[0]} expected exit {expected}, got {want!r}"
            )
        references.append(want)
    print(f"{name} CPython reference completed for {len(cases)} cases", flush=True)
    # Give both executables the same basename. Help and error output include argv[0].
    binary = root / "bin" / src.name
    command = [
        options.compiler,
        "build",
        src,
        "--no-cache",
        "--opt-level",
        options.opt_level,
        "--clang",
        options.clang,
        "--runtime",
        options.runtime,
        "--stdlib-dir",
        stdlib,
        "-o",
        binary,
    ]
    if site:
        command.extend(["--site-packages", site])
    if options.plain_native:
        command.append("--plain-native")
    if options.sanitize:
        command.append("--sanitize")
    compile_result = subprocess.run(command, env=env, timeout=300)
    if compile_result.returncode:
        print(f"{name} native build failed, no native cases executed", flush=True)
        return False
    failures = 0
    for case, want in zip(cases, references, strict=True):
        got = run([binary], case, root, env)
        if got != want:
            failures += 1
            for field, expected, actual in zip(
                ("exit", "stdout", "stderr", "file", "mode", "temporary names"), want, got
            ):
                if expected != actual:
                    print(
                        f"{name} {case[0]} {field} expected {expected!r}, got {actual!r}"
                    )
    print(f"{name} matched {len(cases) - failures}/{len(cases)}", flush=True)
    return not failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--opt-level", choices=("0", "1", "2", "3"), default="0")
    parser.add_argument("--plain-native", action="store_true")
    parser.add_argument("--sanitize", action="store_true")
    parser.add_argument("--wheels", type=Path)
    parser.add_argument(
        "programs",
        nargs="+",
        choices=(
            "tokenize", "click", "black", "click-sentinel", "click-context", "mypy-decorators",
            "click-parameters", "click-files", "click-options", "click-order", "click-streams",
            "click-guess", "click-iter", "click-iter-body", "click-io", "click-io-body",
            "click-find", "click-find-body", "click-fixup", "click-fixup-body",
            "click-compat", "click-compat-body", "click-cache", "click-cache-body",
            "click-open", "click-open-body", "click-open-stream", "click-open-stream-body",
            "click-terminal", "click-terminal-body",
            "click-diagnostics", "click-diagnostics-modules", "click-diagnostics-body",
            "click-echo", "click-echo-modules", "click-filename", "click-filename-body",
            "click-filename-escaped", "click-filename-escaped-body",
            "click-wrap", "click-wrap-body",
            "click-truncate", "click-truncate-body",
            "click-mask", "click-mask-body",
            "click-hidden", "click-hidden-body", "click-prompt", "click-default", "click-invoke",
            "click-rows", "click-rows-body",
            "click-program-name", "click-program-name-body", "click-expand", "click-expand-body",
            "click-batch", "click-batch-body", "click-unpack", "click-unpack-body",
            "click-color", "click-color-body", "click-style", "click-style-body",
            "packaging-specifiers", "black-preview", "black-preview-body",
            "black-tree", "black-grammar", "black-mode", "black-mode-body", "click-help-fields", "click-help-fields-body",
        ),
    )
    options = parser.parse_args()
    if sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        parser.error("requires CPython 3.14.5")
    packages = set(options.programs) - {"tokenize"}
    if packages and not options.wheels:
        parser.error("supply --wheels for Click, Black or packaging")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "bin").mkdir()
        lib = Path(sysconfig.get_path("stdlib"))
        stdlib = root / "stdlib"
        stdlib.mkdir()
        for filename, digest in STDLIB.items():
            (stdlib / filename).write_bytes(verified(lib / filename, digest))
        # Other probes can import tokenize. Keep the script out of their
        # entry directory so it cannot shadow the verified standard library.
        (root / "entry").mkdir()
        token_entry = root / "tokenize-entry" / "tokenize.py"
        token_entry.parent.mkdir()
        shutil.copyfile(stdlib / "tokenize.py", token_entry)
        site = install(root, options.wheels) if packages else None
        programs = {
            "tokenize": (token_entry, TOKENIZE + EXTRA, None),
            "click": (root / "hello.py", CLICK, site),
        }
        if site:
            programs["black"] = (site / "black/__main__.py", BLACK, site)
        references = {}
        if packages & {"click-iter", "click-iter-body"}:
            probe = root / "entry" / "click_iter.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_iter.py", probe)
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "none", "scalar", "string", "empty", "numbers", "tuple",
                    "bytes", "mapping", "text-stream", "binary-stream", "closed",
                )
            ]
            programs["click-iter"] = (probe, cases, site)
            if "click-iter-body" in packages:
                component = root / "iterate"
                component.mkdir()
                body = component / probe.name
                isolated_core(site, component, "_check_iter")
                shutil.copyfile(probe, body)
                programs["click-iter-body"] = (body, cases, site)
                references["click-iter-body"] = probe
        if packages & {"click-batch", "click-batch-body"}:
            probe = root / "entry" / "click_batch.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_batch.py", probe)
            cases = [("widths-and-remainder", (), b"", None)]
            programs["click-batch"] = (probe, cases, site)
            if "click-batch-body" in packages:
                component = root / "component"
                component.mkdir()
                body = component / probe.name
                isolated_core(site, component, "batch")
                shutil.copyfile(probe, body)
                programs["click-batch-body"] = (body, cases, site)
                references["click-batch-body"] = probe
        if packages & {"click-unpack", "click-unpack-body"}:
            probe = root / "entry" / "click_unpack.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_unpack.py", probe)
            cases = [
                (name, (name,), b"", None)
                for name in (
                    "empty", "missing", "extra", "single", "unicode",
                    "short-group", "wildcard-middle", "short-tail", "wildcard-all",
                    "missing-tail", "duplicate-wildcard", "zero-width",
                )
            ]
            programs["click-unpack"] = (probe, cases, site)
            if "click-unpack-body" in packages:
                component = root / "unpack"
                component.mkdir()
                body = component / probe.name
                body.write_text(isolated_unpack(site, probe, component))
                programs["click-unpack-body"] = (body, cases, site)
                references["click-unpack-body"] = probe
        if packages & {"click-color", "click-color-body"}:
            probe = root / "entry" / "click_color.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_color.py", probe)
            cases = [
                (name, (name,), b"", None)
                for name in (
                    "name", "bright", "reset", "lower", "upper", "rgb", "rgb-bg",
                    "low", "high", "unknown", "invalid-rgb", "negative-rgb",
                )
            ]
            programs["click-color"] = (probe, cases, site)
            if "click-color-body" in packages:
                component = root / "color"
                component.mkdir()
                body = component / probe.name
                body.write_text(isolated_color(site, probe))
                programs["click-color-body"] = (body, cases, site)
                references["click-color-body"] = probe
        if packages & {"click-style", "click-style-body"}:
            probe = root / "entry" / "click_style.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (name, (name,), b"", None)
                for name in (
                    "plain", "empty", "integer", "boolean", "bytes", "none", "rgb",
                    "flags", "unknown", "high", "negative",
                )
            ]
            programs["click-style"] = (probe, cases, site)
            if "click-style-body" in packages:
                component = root / "style"
                component.mkdir()
                body = component / probe.name
                body.write_text(isolated_color(site, probe, style=True))
                programs["click-style-body"] = (body, cases, site)
                references["click-style-body"] = probe
        if packages & {"black-preview", "black-preview-body"}:
            probe, body = preview_entries(site, root)
            cases = [("all-members", (), b"", None)]
            programs["black-preview"] = (probe, cases, site)
            programs["black-preview-body"] = (body, cases, site)
            references["black-preview-body"] = probe
        if "packaging-specifiers" in packages:
            probe = root / "entry" / "packaging_specifiers.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "same", "version", "operator", "reset", "wildcard", "invalid",
                    "keyword", "hash", "reflected", "set", "cache", "filter", "arbitrary",
                )
            ]
            programs["packaging-specifiers"] = (probe, cases, site)
        if "black-grammar" in packages:
            probe = root / "entry" / "black_grammar.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "operators", "tokens", "aliases", "mutate", ":=", "**=", "->",
                    "!", "<<=", "≤", "not-an-operator",
                )
            ]
            programs["black-grammar"] = (probe, cases, site)
        if "black-tree" in packages:
            probe = root / "entry" / "black_tree.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "empty", "context", "override", "prefix", "retained", "nested",
                    "copy", "duplicate", "occupied", "invalid", "siblings",
                )
            ]
            programs["black-tree"] = (probe, cases, site)
        if packages & {"black-mode", "black-mode-body"}:
            probe, body, cases = mode_entries(site, root)
            programs["black-mode"] = (probe, cases, site)
            programs["black-mode-body"] = (body, cases, site)
            references["black-mode-body"] = probe
        if "mypy-decorators" in packages:
            probe = root / "entry" / "mypy_decorators.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/mypy_decorators.py", probe
            )
            programs["mypy-decorators"] = (
                probe,
                [("trait-and-decorator-factory", (), b"", None)],
                site,
            )
        if packages & {"click-help-fields", "click-help-fields-body"}:
            probe = root / "entry" / "click_help_fields.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_help_fields.py", probe
            )
            cases = [
                (case, (case,), b"", None)
                for case in ("empty", "single", "env", "default", "all")
            ]
            programs["click-help-fields"] = (probe, cases, site)
            if "click-help-fields-body" in packages:
                # Import the original field declaration in a separate package.
                # CPython uses the complete wheel for all five references.
                component = root / "fields"
                package = component / "click"
                package.mkdir(parents=True)
                (package / "__init__.py").write_text("")
                source = (site / "click/types.py").read_text()
                lines = [
                    ast.get_source_segment(source, stmt)
                    for stmt in ast.parse(source).body
                    if (isinstance(stmt, ast.ClassDef) and stmt.name == "OptionHelpExtra")
                    or (isinstance(stmt, (ast.Import, ast.ImportFrom))
                        and ast.get_source_segment(source, stmt) in {
                            "from __future__ import annotations", "import typing as t",
                        })
                ]
                assert len(lines) == 3 and lines[-1].startswith("class OptionHelpExtra(")
                (package / "types.py").write_text("\n".join(lines) + "\n")
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-help-fields-body"] = (body, cases, site)
                references["click-help-fields-body"] = probe
        # Compare full installed imports separately from the same modules
        # with the package initializer omitted. Copy whole modules verbatim.
        for name, scenarios in (
            (
                "click-diagnostics",
                ("none", "str", "empty-list", "tuple", "quoted", "one", "several", "empty"),
            ),
            (
                "click-echo",
                (
                    "default", "empty", "unicode", "err", "mixed", "bytes", "array", "int",
                    "strip", "keep", "force-strip", "memory", "binary-memory", "file",
                    "wrong-kind", "closed",
                ),
            ),
        ):
            module_check = name + "-modules"
            body_check = "click-diagnostics-body" in packages and name == "click-diagnostics"
            if not body_check and not packages & {name, module_check}:
                continue
            probe = root / "entry" / (name.replace("-", "_") + ".py")
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (case, (case,), b"", b"older bytes" if case == "file" else None)
                for case in scenarios
            ]
            programs[name] = (probe, cases, site)
            if body_check:
                component = root / "diagnostics"
                package = component / "click"
                package.mkdir(parents=True)
                (package / "__init__.py").write_text("")
                source = (site / "click/exceptions.py").read_text()
                imported = {
                    "from __future__ import annotations", "import collections.abc as cabc",
                    "from gettext import ngettext",
                }
                names = {"_join_param_hints", "_format_possibilities"}
                parts = [
                    ast.get_source_segment(source, node)
                    for node in ast.parse(source).body
                    if (
                        isinstance(node, (ast.Import, ast.ImportFrom))
                        and ast.get_source_segment(source, node) in imported
                    ) or (
                        isinstance(node, ast.FunctionDef) and node.name in names
                        and not node.decorator_list
                    )
                ]
                assert len(parts) == len(imported) + len(names)
                (package / "exceptions.py").write_text("\n".join([*parts, ""]))
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-diagnostics-body"] = (body, cases, site)
                references["click-diagnostics-body"] = probe
            if module_check in packages:
                component = root / module_check
                package = component / "click"
                package.mkdir(parents=True)
                (package / "__init__.py").write_text("")
                for module in (site / "click").glob("*.py"):
                    if module.name != "__init__.py":
                        shutil.copyfile(module, package / module.name)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs[module_check] = (body, cases, site)
                references[module_check] = probe
        if packages & {"click-terminal", "click-terminal-body"}:
            probe = root / "entry" / "click_terminal.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_terminal.py", probe)
            cases = [
                (case, (case,), b"", b"unchanged" if case == "reader" else None)
                for case in (
                    "default", "stdin", "stdout", "stderr", "memory", "closed",
                    "color", "reader", "fixup", "wrapper",
                )
            ]
            programs["click-terminal"] = (probe, cases, site)
            if "click-terminal-body" in packages:
                component = root / "terminal"
                component.mkdir()
                isolated_io(site, component, terminal=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-terminal-body"] = (body, cases, site)
                references["click-terminal-body"] = probe
        if packages & {"click-open-stream", "click-open-stream-body"}:
            probe = root / "entry" / "click_open_stream.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_open_stream.py", probe)
            cases = [
                (case, (case,), data, source)
                for case, data, source in (
                    ("stdin", b"\xc3\xa9x\r\nrest", None),
                    ("binary-stdin", b"\x00\xff\r\n", None),
                    ("stdout", b"", None),
                    ("binary-stdout", b"", None),
                    ("stdout-codec", b"", None),
                    ("read", b"", b"a\xffb\r\n"),
                    ("read-binary", b"", b"\x00\xffbody"),
                    ("missing", b"", None),
                    ("direct", b"", b"old"),
                    ("append", b"", b"old"),
                    ("exclusive", b"", b"preserved"),
                    ("atomic-new", b"", None),
                    ("atomic-replace", b"", b"old"),
                    ("atomic-binary", b"", b"old"),
                    ("atomic-update", b"", b"old"),
                    ("atomic-read", b"", b"preserved"),
                    ("atomic-append", b"", b"preserved"),
                    ("atomic-exclusive", b"", None),
                )
            ]
            programs["click-open-stream"] = (probe, cases, site)
            if "click-open-stream-body" in packages:
                component = root / "open-stream"
                component.mkdir()
                isolated_io(site, component, streams=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-open-stream-body"] = (body, cases, site)
                references["click-open-stream-body"] = probe
        if packages & {"click-open", "click-open-body"}:
            probe = root / "entry" / "click_open.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_open.py", probe)
            cases = [
                (case, (case,), b"", data)
                for case, data in (
                    ("text", "éa\r\n文\rfinal\n".encode()),
                    ("replace", b"\xffx\n\xff\rmore"),
                    ("latin1", b"\xe9x\r\nfin"),
                    ("binary", b"\x00\xff\r\n\x80"),
                    ("fd", b"ab\ncd\n"),
                    ("fd-write", b"keep-tail"),
                    ("fd-append", b"prefix"),
                    ("update", b"ab\nxy"),
                    ("text-update", b"x\r\ny\nz"),
                    ("write", b"truncate"),
                    ("append", b"prefix"),
                    ("create", None),
                    ("write-binary", b"old"),
                    ("missing", None),
                    ("exclusive", b"keep"),
                    ("negative", None),
                    ("codec", b"truncate before codec lookup"),
                    ("rr", b"keep"),
                    ("rw", b"keep"),
                    ("rbt", b"keep"),
                    ("b", b"keep"),
                )
            ]
            programs["click-open"] = (probe, cases, site)
            if "click-open-body" in packages:
                component = root / "open"
                component.mkdir()
                isolated_io(site, component, opening=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-open-body"] = (body, cases, site)
                references["click-open-body"] = probe
        if packages & {"click-cache", "click-cache-body"}:
            probe = root / "entry" / "click_cache.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_cache.py", probe)
            cases = [
                (case, (case,), data, None)
                for case, data in (
                    ("identity", b""),
                    ("selection", b""),
                    ("stdin", "Aé猫\nmore".encode()),
                    ("stdout", b""),
                    ("stderr", b""),
                    ("redirect", b""),
                    ("none", b""),
                    ("text", b"\xc3\xa9\xff\r\nrest"),
                    ("encode", b""),
                    ("binary", b"\xff\x00raw\n"),
                )
            ]
            programs["click-cache"] = (probe, cases, site)
            if "click-cache-body" in packages:
                component = root / "cache"
                component.mkdir()
                isolated_io(site, component, cache=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-cache-body"] = (body, cases, site)
                references["click-cache-body"] = probe
        for name, vectors in (
            ("click-default", (
                "scalar", "blank", "none", "unset", "missing", "empty", "quantity",
                "title", "disabled", "replacement", "error",
            )),
            ("click-invoke", (
                "direct", "command", "no-callback", "keyword", "default", "missing",
                "double", "extra", "error",
            )),
        ):
            if name in packages:
                probe = root / "entry" / (name.replace("-", "_") + ".py")
                shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
                cases = [(f"{name}-{case}", (case,), b"", None) for case in vectors]
                programs[name] = (probe, cases, site)
        if "click-prompt" in packages:
            probe = root / "entry" / "click_prompt.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                (f"prompt-{case}", (case,), b"", b"ok\n" if case == "file" else None)
                for case in (
                    "plain", "text", "numbers", "empty", "hidden", "custom",
                    "other", "none", "file",
                )
            ]
            programs["click-prompt"] = (probe, cases, site)
        if packages & {"click-hidden", "click-hidden-body"}:
            probe = root / "entry" / "click_hidden.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [
                ("hidden-unicode", ("é> ",), "a雪b\n".encode(), None),
                ("hidden-empty", ("",), b"\n", None),
                ("hidden-partial", ("> ",), b"abc", None),
                ("hidden-multiple", ("first> ",), b"abc\nlast\n", None),
                ("hidden-eof", ("one> ",), b"", None),
                ("hidden-crlf", ("one> ",), b"abc\r\n", None),
            ]
            programs["click-hidden"] = (probe, cases, site)
            if "click-hidden-body" in packages:
                component = root / "hidden"
                package = component / "click"
                package.mkdir(parents=True)
                (package / "__init__.py").write_text("")
                source = (site / "click/termui.py").read_text()
                [helper] = [
                    node for node in ast.parse(source).body
                    if isinstance(node, ast.FunctionDef) and node.name == "hidden_prompt_func"
                ]
                assert not helper.decorator_list
                (package / "termui.py").write_text(ast.get_source_segment(source, helper) + "\n")
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-hidden-body"] = (body, cases, site)
                references["click-hidden-body"] = probe
        for name, scenarios in (
            ("click-mask", (
                "empty", "only", "miss", "token", "digit", "underscore", "prefix",
                "metachar", "whitespace", "combining", "numbers", "unicode", "quote",
                "backslash", "newline", "nul", "overlap", "mask",
            )),
            ("click-truncate", (
                "empty", "plain", "unicode", "opening", "closing", "adjacent",
                "mixed", "invalid", "partial", "multiline",
            )),
            ("click-wrap", (
                "empty", "plain", "word", "space", "indents", "visible", "ansi",
                "paragraphs", "raw", "raw-indent", "tabs", "unicode", "blank",
                "consecutive", "mixed", "zero", "negative",
            )),
            ("click-rows", (
                "empty", "unchanged", "negative", "padding", "many", "unicode",
                "lazy", "huge", "negative-huge", "limit", "identity",
            )),
            ("click-expand", (
                "expand-empty", "expand-literal", "expand-user", "expand-vars", "expand-preserve",
                "expand-recursive", "expand-shallow", "expand-disabled", "expand-directory",
                "expand-class", "expand-hidden", "expand-links", "expand-many",
            )),
            ("click-program-name", (
                "implicit", "empty", "script", "relative", "directory",
                "explicit", "module", "main", "dot", "suffix",
            )),
            ("click-filename", (
                "text", "short", "trailing", "bytes", "short-bytes", "invalid",
                "path", "short-path", "nul", "empty",
            )),
            ("click-filename-escaped", ("escaped", "escaped-valid")),
        ):
            body_name = name + "-body"
            if not packages & {name, body_name}:
                continue
            probe = root / "entry" / (name.replace("-", "_") + ".py")
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli" / probe.name, probe)
            cases = [(case, (case,), b"", None) for case in scenarios]
            programs[name] = (probe, cases, site)
            if body_name in packages:
                component = root / body_name
                package = component / "click"
                package.mkdir(parents=True)
                (package / "__init__.py").write_text("")
                if name in {"click-truncate", "click-mask"}:
                    if name == "click-truncate":
                        isolated_wrap(site, package)
                    else:
                        isolated_mask(site, package)
                    body = component / probe.name
                    shutil.copyfile(probe, body)
                    programs[body_name] = (body, cases, site)
                    references[body_name] = probe
                    continue
                filename = "formatting.py" if name in {"click-rows", "click-wrap"} else "utils.py"
                source = (site / "click" / filename).read_text()
                imports = {"from __future__ import annotations", "import os", "import sys"}
                function = "format_filename"
                if name == "click-wrap":
                    imports = {"from __future__ import annotations", "from ._compat import term_len"}
                    function = "wrap_text"
                    isolated_wrap(site, package)
                if name == "click-rows":
                    imports = {"from __future__ import annotations", "import collections.abc as cabc"}
                    function = "iter_rows"
                if name == "click-program-name":
                    imports.update({"import typing as t", "from types import ModuleType"})
                    function = "_detect_program_name"
                if name == "click-expand":
                    imports.remove("import sys")
                    imports.update({"import collections.abc as cabc", "import re"})
                    function = "_expand_args"
                parts = [
                    ast.get_source_segment(source, node)
                    for node in ast.parse(source).body
                    if (
                        isinstance(node, (ast.Import, ast.ImportFrom))
                        and ast.get_source_segment(source, node) in imports
                    ) or (
                        isinstance(node, ast.FunctionDef) and node.name == function
                        and not node.decorator_list
                    )
                ]
                assert len(parts) == len(imports) + 1 and set(parts[:-1]) == imports
                (package / filename).write_text("\n".join([*parts, ""]))
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs[body_name] = (body, cases, site)
                references[body_name] = probe
        if packages & {"click-compat", "click-compat-body"}:
            probe = root / "entry" / "click_compat.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_compat.py", probe)
            cases = [
                (case, (case,), b"", None) for case in (
                    "reader", "automatic", "writer", "encode", "memory", "compatible",
                    "recode", "closed", "unknown", "detach", "output", "stdout",
                    "proxy-write", "proxy-read", "proxy-detach", "proxy-closed",
                )
            ]
            cases.extend([
                ("file", ("file",), b"", "é猫\r\nnext\n".encode()),
                ("raw", ("raw",), b"", "é猫🌊\r\nnext\n".encode()),
                ("stdin", ("stdin",), "aé猫\nrest".encode(), None),
            ])
            programs["click-compat"] = (probe, cases, site)
            if "click-compat-body" in packages:
                component = root / "compat"
                component.mkdir()
                isolated_io(site, component, compat=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-compat-body"] = (body, cases, site)
                references["click-compat-body"] = probe
        if packages & {"click-fixup", "click-fixup-body"}:
            probe = root / "entry" / "click_fixup.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_fixup.py", probe)
            cases = [
                (case, (case,), b"", source)
                for case, source in (
                    ("memory", None),
                    ("read", b"abcdefghi"),
                    ("raw", b"abcdefghi"),
                    ("write", None),
                    ("closed", None),
                    ("update", None),
                )
            ]
            programs["click-fixup"] = (probe, cases, site)
            if "click-fixup-body" in packages:
                component = root / "fixup"
                component.mkdir()
                isolated_io(site, component, fixup=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-fixup-body"] = (body, cases, site)
                references["click-fixup-body"] = probe
        if packages & {"click-find", "click-find-body"}:
            probe = root / "entry" / "click_find.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_find.py", probe)
            cases = [
                (case, (case,), data, source)
                for case, data, source in (
                    ("memory", b"", None),
                    ("binary", b"", None),
                    ("wrapper", b"", None),
                    ("ascii", b"", None),
                    ("read", b"", "é猫\r\nnext\n".encode()),
                    ("write", b"", None),
                    ("stdin", "Aé猫🌊\nrest".encode(), None),
                    ("stdout", b"", None),
                    ("stderr", b"", None),
                )
            ]
            programs["click-find"] = (probe, cases, site)
            if "click-find-body" in packages:
                component = root / "find"
                component.mkdir()
                isolated_io(site, component, find=True)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-find-body"] = (body, cases, site)
                references["click-find-body"] = probe
        if packages & {"click-io", "click-io-body"}:
            probe = root / "entry" / "click_io.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_io.py", probe)
            text = "é猫🌊\r\nnext\n".encode()
            cases = [
                (case, (case,), data, source)
                for case, data, source in (
                    ("text", b"", None),
                    ("bytes", b"", None),
                    ("wrapper", b"", None),
                    ("read-text", b"", text),
                    ("read-bytes", b"", b"\xffraw"),
                    ("write-text", b"", None),
                    ("write-bytes", b"", None),
                    ("stdin", text, None),
                    ("stdout", b"", None),
                    ("stderr", b"", None),
                )
            ]
            programs["click-io"] = (probe, cases, site)
            if "click-io-body" in packages:
                component = root / "io"
                component.mkdir()
                isolated_io(site, component)
                body = component / probe.name
                shutil.copyfile(probe, body)
                programs["click-io-body"] = (body, cases, site)
                references["click-io-body"] = probe
        if "click-streams" in packages:
            probe = root / "entry" / "click_streams.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_streams.py", probe
            )
            cases = [
                (case, (case,), data, None)
                for case, data in (
                    ("cache", b""),
                    ("read", "café\r\n猫\n".encode()),
                    ("bytes", b"\xff\x00binary\n"),
                    ("table", b""),
                    ("mixed", b""),
                    ("empty", b""),
                    ("ansi", b""),
                )
            ]
            programs["click-streams"] = (probe, cases, site)
        if "click-guess" in packages:
            probe = root / "entry" / "click_guess.py"
            shutil.copyfile(Path(__file__).parent / "fixtures/real_cli/click_guess.py", probe)
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "none", "empty-list", "empty-tuple", "int", "float", "text",
                    "bool", "bytes", "sequence", "pairs", "groups", "override", "parameter",
                )
            ]
            programs["click-guess"] = (probe, cases, site)
        if "click-order" in packages:
            probe = root / "entry" / "click_order.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_order.py", probe
            )
            cases = [
                (case, (case,), b"", None)
                for case in ("empty", "absent", "repeat", "eager", "reverse", "external", "duplicate")
            ]
            programs["click-order"] = (probe, cases, site)
        if "click-options" in packages:
            probe = root / "entry" / "click_options.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_options.py", probe
            )
            cases = [
                (case, args, b"", None)
                for case, args in (
                    ("empty", ()),
                    ("lower", ("--name", "猫")),
                    ("short", ("-nAnna", "tail")),
                    ("repeat", ("--Name=one", "--NAME", "two")),
                    ("pair", ("--pair", "α", "β")),
                    ("flag", ("--optional",)),
                    ("next", ("--optional", "--name", "Ada")),
                    ("value", ("--optional=on", "--", "--pair")),
                    ("bad-pair", ("--pair", "partial")),
                    ("unknown", ("--bogus",)),
                )
            ]
            programs["click-options"] = (probe, cases, site)
        if "click-files" in packages:
            probe = root / "entry" / "click_files.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_files.py", probe
            )
            cases = [
                (case, (case,), b"", content)
                for case, content in (
                    ("text", "café\r\n猫\nlast".encode()),
                    ("binary", b"one\r\n\xff\nend"),
                    ("empty", b""),
                    ("borrowed", b"first\nsecond\n"),
                    ("missing", None),
                )
            ]
            programs["click-files"] = (probe, cases, site)
        if "click-parameters" in packages:
            probe = root / "entry" / "click_parameters.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_parameters.py", probe
            )
            cases = [
                (case, (case,), b"", None)
                for case in (
                    "low", "high", "closed", "inside", "invalid", "unicode",
                    "missing", "unprocessed", "uuid", "existing", "bad-uuid",
                )
            ]
            programs["click-parameters"] = (probe, cases, site)
        if "click-context" in packages:
            probe = root / "entry" / "click_context.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_context.py", probe
            )
            cases = [
                (case, (case,), b"", None)
                for case in ("normal", "deferred", "nested", "error", "reuse")
            ]
            programs["click-context"] = (probe, cases, site)
        if "click-sentinel" in packages:
            # Exercise a dependency in isolation without renaming or editing
            # its source. This component does not count as a CLI pass.
            component = root / "sentinel"
            component.mkdir()
            shutil.copyfile(site / "click/_utils.py", component / "_utils.py")
            probe = root / "entry" / "click_sentinel.py"
            shutil.copyfile(
                Path(__file__).parent / "fixtures/real_cli/click_sentinel.py", probe
            )
            programs["click-sentinel"] = (
                probe,
                [("identity-copy-repr", (), b"", None)],
                component,
            )
        passed = True
        for name in dict.fromkeys(options.programs):
            src, cases, packages_dir = programs[name]
            passed &= compare(
                options, name, src, cases, root, stdlib, packages_dir, references.get(name)
            )
        return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
