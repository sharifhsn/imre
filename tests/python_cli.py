"""Exercise native script and command-string launches, including refusal paths."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check_command_path(root, ok, refused):
    first = root / "query's modules λ"
    package = first / "reports"
    package.mkdir(parents=True)
    (package / "__init__.py").write_text("")
    (package / "values.py").write_text("answer = 42\n")
    (package / "query.py").write_text(
        "import sys\nfrom .values import answer\n"
        "def main() -> None:\n    print(sys.path[0], answer)\n"
    )
    other = root / "other"
    other.mkdir()
    (other / "reports.py").write_text("answer = 0\n")
    (root / "reports.py").write_text("answer = -1\n")
    (root / "only_local.py").write_text("answer = -1\n")
    (other / "only_env.py").write_text("answer = 0\n")
    decoded = f'__import__("os").fsdecode({os.fsencode(first)!r})'
    prefix = f"import sys; sys.path = [{decoded}] + sys.path; "
    query = "from reports.query import main; main()"
    ok("-I", "-B", "-c", prefix + query, expected=f"{first} 42\n".encode())
    ok("-I", "-c",
       f"import os as fs, sys; sys.path = [fs.fsdecode({os.fsencode(root)!r})"
       f" + {('/' + first.name)!r}] + sys.path; " + query,
       expected=f"{first} 42\n".encode())
    if sys.platform in ("linux", "darwin"):
        # The sealed prefix can already have a Python implementation in the
        # module graph. Use it after extending the search roots and importing.
        ok("-I", "-c",
           f"import os as fs, sys; sys.path = [{str(first)!r}] + sys.path; "
           + query + "; print(fs.path.getsize('reports.py'))",
           expected=f"{first} 42\n{(root / 'reports.py').stat().st_size}\n".encode())
    ok("-I", "-c",
       "from os import fsdecode as decode; import sys; "
       f"sys.path = [decode(filename={os.fsencode(first)!r})] + sys.path; " + query,
       expected=f"{first} 42\n".encode())
    ok("-S", "-c",
       f"import sys as s\ns.path = [{str(first)!r}, {str(other)!r}] + s.path\n"
       f"{query}\nprint(s.path[1:][0], s.path[2] == '')",
       expected=f"{first} 42\n{other} True\n".encode())
    for name in ("only_local", "only_env"):
        refused("-I", "-B", "-c", prefix + f"import {name}", message=name.encode(),
                extra={"PYTHONPATH": str(other)})
    refused("-I", "-c", "import sys; sys.path = ['.'] + sys.path", message=b"absolute")
    refused("-I", "-c", "import sys; sys.path = [sys.argv[1]] + sys.path", first,
            message=b"literal")
    refused("-I", "-c", f"import sys as __import__; __import__.path = [{decoded}] + __import__.path",
            message=b"literal")
    refused("-I", "-c", prefix.replace('"os"', "sys.argv[1]") + query, "os", message=b"literal")
    refused("-I", "-c", prefix.replace(decoded, r"__import__('os').fsdecode(b'/\xff')") + query,
            message=b"UTF-8")
    refused("-I", "-c", "print(0); " + prefix + query, message=b"imports must precede")


def check_io_compaction_allocation(imre, root, run):
    fixture = Path(__file__).with_name("fixtures") / "refuse_io_compaction.c"
    wrapper = root / "refuse_io_compaction.o"
    subprocess.run(["cc", "-c", fixture, "-o", wrapper], check=True)
    flags = "\x1f".join([
        "-C", f"link-arg={wrapper}",
        "-C", "link-arg=-Wl,--wrap=malloc,--wrap=realloc,--wrap=calloc,--wrap=free",
    ])
    payload = root / "short-read.bin"
    payload.write_bytes(b"0123456789abcdefGHIJKLMNOPQRSTUV")
    source = (
        f"stream = open({str(payload)!r}, 'rb')\n"
        "print(stream.read(4096) == b'0123456789abcdefGHIJKLMNOPQRSTUV')\n"
        "print(stream.read() == b'')\nstream.close()\n"
    )
    for refuse in (0, 1):
        result = run(imre, "-c", source, extra={
            "IMRE_ENCODED_FLAGS": flags,
            "IMRE_TEST_IO_COMPACTION_ALLOCATION": str(refuse),
        })
        assert (result.returncode, result.stdout, result.stderr) == (
            0, b"True\nTrue\n", b"refused\n" if refuse else b"",
        ), (refuse, result)
    for receive_flags in (0, 2):
        source = f"""import socket
listener = socket.socket()
listener.bind(("127.0.0.1", 0))
listener.listen(1)
sender = socket.socket()
sender.connect(listener.getsockname())
receiver, _ = listener.accept()
sender.sendall(b"0123456789abcdefGHIJKLMNOPQRSTUV")
sender.shutdown(socket.SHUT_WR)
print(receiver.recv(4096, {receive_flags}) == b"0123456789abcdefGHIJKLMNOPQRSTUV")
print(receiver.recv(1) == {b"0" if receive_flags else b""!r})
receiver.close()
sender.close()
listener.close()
"""
        for refuse in (0, 1):
            result = run(imre, "-c", source, extra={
                "IMRE_ENCODED_FLAGS": flags,
                "IMRE_TEST_IO_COMPACTION_ALLOCATION": str(refuse),
            })
            assert (result.returncode, result.stdout, result.stderr) == (
                0, b"True\nTrue\n", b"refused\n" if refuse else b"",
            ), (receive_flags, refuse, result)


def check_fixed_float_allocation(imre, root, run):
    fixtures = Path(__file__).resolve().with_name("fixtures")
    wrapper = root / "refuse_fixed_float.o"
    subprocess.run(["cc", "-c", fixtures / "refuse_fixed_float_format.c", "-o", wrapper], check=True)
    flags = "\x1f".join([
        "-C", f"link-arg={wrapper}",
        "-C", "link-arg=-Wl,--wrap=imre_float_format,--wrap=malloc,--wrap=realloc,--wrap=calloc",
    ])
    source = fixtures / "fixed_float_format_allocation.py"
    for optimization in (0, 3):
        executable = root / f"fixed-float-O{optimization}"
        built = run(imre, "build", source, "--no-cache", "--opt-level", str(optimization), "-o", executable,
                    extra={"IMRE_ENCODED_FLAGS": flags})
        assert built.returncode == 0, built
        for shape in (0, 3, 6):
            for prefix in (0, 1):
                arguments = ("1.25", str(shape), str(prefix))
                reference = run(sys.executable, "-B", source, *arguments)
                assert reference.returncode == 0 and not reference.stderr, reference
                for policy in ("none", "buffer", "owner"):
                    failed = policy == "owner" or (policy == "buffer" and shape != 6)
                    result = run(executable, *arguments, extra={
                        "FIXED_FLOAT_REFUSE": policy,
                        "FIXED_FLOAT_CALL": str(1 + prefix),
                    })
                    expected = b"MemoryError\n" + reference.stdout.partition(b"\n")[2] if failed else reference.stdout
                    assert (result.returncode, result.stdout, result.stderr) == (
                        0, expected, b"fixed_float_allocation_refused\n" if failed else b"",
                    ), (optimization, shape, prefix, policy, result)


def check_raise_site_allocation(imre, root, run):
    fixture = Path(__file__).with_name("fixtures") / "exceptions" / "refuse_raise_site.c"
    wrapper = root / "refuse_raise_site.o"
    subprocess.run(["cc", "-c", fixture, "-o", wrapper], check=True)
    flags = "\x1f".join([
        "-C", f"link-arg={wrapper}",
        "-C", "link-arg=-Wl,--wrap=imre_exception_at_frame,--wrap=malloc",
    ])
    source = "try:\n    raise ValueError('original')\nexcept ValueError as error:\n    print(error)\nprint('later')"
    for ordinal in (0, 1, 2):
        result = run(imre, "-c", source, extra={
            "IMRE_ENCODED_FLAGS": flags,
            "IMRE_TEST_RAISE_SITE_ALLOCATION": str(ordinal),
        })
        assert (result.returncode, result.stdout, result.stderr) == (
            0, b"original\nlater\n", b"refused\n" if ordinal else b"",
        ), (ordinal, result)


def check_python_process_identity(imre, root, env):
    import select
    import signal

    source = (
        "import os, sys\n"
        "assert sys.argv[-1] == 'tail' and sys.orig_argv[1] == '-B'\n"
        "os.write(1, (str(os.getpid()) + '\\n').encode())\n"
        "os.read(0, 1)\n"
    )
    script = root / "process_identity.py"
    script.write_text(source)
    run_script = root / "run_identity.py"
    run_script.write_text(source.replace("'-B'", "'run'"))
    tmp = root / "scratch"
    tmp.mkdir()
    for args, sig, disposition in (
        (["-B", "-c", source], signal.SIGTERM, signal.SIG_IGN),
        (["-B", script], signal.SIGKILL, signal.SIG_DFL),
        (["run", "-q", run_script, "--"], signal.SIGTERM, signal.SIG_IGN),
        (["-B", "-c", source], signal.SIGINT, signal.SIG_DFL),
    ):
        def before_exec():
            signal.signal(signal.SIGCHLD, disposition)

        with subprocess.Popen(
            [imre, *args, "tail"], env=env | {"TMPDIR": str(tmp)}, cwd=root, start_new_session=True,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, preexec_fn=before_exec,
        ) as child:
            try:
                assert select.select([child.stdout], [], [], 600)[0], "payload did not report its PID"
                got = child.stdout.readline()
                assert got == f"{child.pid}\n".encode(), (got, child.poll())
                assert not any(tmp.rglob(".imre-exec-fd-*"))
                if sys.platform.startswith("linux"):
                    # The compiler temporarily needs waitable children for its linker.
                    lines = Path(f"/proc/{child.pid}/status").read_text().splitlines()
                    ignored = int(next(line.split()[1] for line in lines if line.startswith("SigIgn:")), 16)
                    assert bool(ignored & (1 << (signal.SIGCHLD - 1))) == (disposition == signal.SIG_IGN)
                child.send_signal(sig)
                assert child.wait(timeout=10) == -sig
            finally:
                # Also release a payload left behind by a regressed wrapper.
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass


def check_installation_paths(imre, root, run):
    venv = root.resolve() / "venv"
    python = venv / "bin" / "python"
    python.parent.mkdir(parents=True)
    python.symlink_to(imre)
    packages = Path("lib/imre3.14/site-packages")
    (venv / packages).mkdir(parents=True)
    source = """
import importlib.machinery
import site
import sys
import sysconfig

current = sysconfig.get_paths()
relative = sysconfig.get_paths("venv", vars={"base": "", "platbase": ""})
assert sysconfig.get_config_var("EXT_SUFFIX") == importlib.machinery.EXTENSION_SUFFIXES[0]
assert sysconfig.get_path("scripts", scheme="venv", expand=False) == "{base}/bin"
print(sys.executable, getattr(sys, "_base_executable", None))
print(sys.prefix, sys.exec_prefix, sys.base_prefix, sys.base_exec_prefix)
print(sysconfig.get_path("stdlib"), sysconfig.get_config_var("prefix"))
print(current["scripts"], current["purelib"], current["data"])
print(relative["scripts"], relative["platlib"], relative["data"] == "")
print(sys.path, site.getsitepackages(), importlib.machinery.EXTENSION_SUFFIXES)
"""
    # Changing the venv's home must also invalidate a cached command when
    # neither base installation has any directories on the search path.
    for name, include_base in (("base", False), ("relocated", True)):
        base = root / name
        (venv / "pyvenv.cfg").write_text(
            f"home = {base}/bin\ninclude-system-site-packages = {include_base}\n"
        )
        paths = [str(venv / packages)]
        sites = paths + ([str(base / packages)] if include_base else [])
        result = run(python, "-I", "-c", source)
        expected = (
            f"{python} {imre}\n"
            f"{venv} {venv} {base} {base}\n"
            f"{base}/lib/imre3.14 {base}\n"
            f"{venv}/bin {venv / packages} {venv}\n"
            f"bin {packages} True\n"
            f"{paths} {sites} ['.imre1.a', '.imre.a']\n"
        )
        assert (result.returncode, result.stdout, result.stderr) == (0, expected.encode(), b""), result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, required=True)
    imre = parser.parse_args().compiler.resolve()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("IMRE", "PYTHON"))
        }
        env["IMRE_CACHE_DIR"] = str(root / "cache")

        def run(exe, *args, extra=None, stdin=None, timeout=60):
            return subprocess.run(
                [exe, *args],
                cwd=root,
                env=env | (extra or {}),
                input=stdin,
                capture_output=True,
                check=False,
                timeout=timeout,
            )

        def ok(*args, expected, **kwargs):
            result = run(imre, *args, **kwargs)
            assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result

        def refused(*args, message, **kwargs):
            result = run(imre, *args, **kwargs)
            assert result.returncode != 0 and result.stdout == b"", result
            assert message in result.stderr, result

        check_installation_paths(imre, root, run)
        refused("-c", "import sysconfig, sys; print(sysconfig.get_path(sys.argv[1]))",
                "stdlib", message=b"sysconfig requires a literal name")
        for write in ("sys.path.append('.')", "p[0] = '.'", "p += ['.']", "list.reverse(p)",
                      "p.sort()", "other = p; other.append('.')"):
            refused("-c", "import sys; p = sys.path; " + write, message=b"mutation of sys.path")
        refused("-c", "from importlib.machinery import EXTENSION_SUFFIXES; "
                "suffixes = EXTENSION_SUFFIXES; suffixes.clear()",
                message=b"mutation of importlib.machinery.EXTENSION_SUFFIXES")
        ok("-S", "-c", """
import sys
p = sys.path
paths = list(p)
paths.append("extra")
sliced = p[:]
sliced.append("extra")
print(p is sys.path, paths == sliced == p + ["extra"], "extra" in sys.path)
""", expected=b"True True False\n")

        # After -c or the file, option-like tokens are program arguments.
        source = "import sys; print(sys.orig_argv[1], sys.argv[0], sys.argv[1]); print(input())"
        ok("-B", "-c", source, "-m", stdin="λ\n".encode(), expected="-B -c -m\nλ\n".encode())
        script = root / "main.py"
        script.write_text(source)
        ok("-B", "main.py", "--include-module", stdin=b"hello\n",
           expected=b"-B main.py --include-module\nhello\n")
        flags = (
            "    import sys\n"
            "    print(sys.implementation.name, sys.flags.optimize, sys.flags.no_site, "
            "sys.flags.isolated, sys.flags.dont_write_bytecode, __debug__)\n"
        )
        ok("-IBOS", "-c", flags, expected=b"imre 1 1 1 1 False\n",
           extra={"IMREFLAGS": "--invalid", "PYTHONOPTIMIZE": "2"})
        ok("-S", "-c", flags, expected=b"imre 2 1 0 0 False\n",
           extra={"PYTHONOPTIMIZE": "2"})

        ok("-EsP", "-X", "utf8=1", "-Werror", "-X", "warn_default_encoding", "-c",
           "import sys; print(sys.flags.ignore_environment, sys.flags.no_user_site, "
           "sys.flags.safe_path, sys.flags.utf8_mode, sys.flags.warn_default_encoding)",
           expected=b"1 1 True 1 1\n", extra={"PYTHONTRACEMALLOC": "1"})

        check_command_path(root, ok, refused)

        # The frozen module flag selects the source during compilation.
        (root / "__hello__.py").write_text("initialized = 73\n")
        script.write_text("from __hello__ import initialized\nprint(initialized)\n")
        ok("-BS", "-Xfrozen_modules=off", script, expected=b"73\n")
        refused("-X", "frozen_modules=no", script, message=b"expect on or off")

        # Search explicit directories without running site hooks or executable .pth files.
        site = root / "packages"
        site.mkdir()
        (site / "helper.py").write_text(
            "import math\ndef value(n: int) -> int: return n + 1\n"
            "def unused() -> int: return math.Missing()\n"
        )
        script.write_text("from helper import value\nprint(value(41))\n")
        search = {"PYTHONPATH": str(site)}
        ok(script, extra=search, expected=b"42\n")
        refused(script, extra=search | {"IMREFLAGS": "--all-definitions"}, message=b"Missing")
        refused("-I", script, extra=search, message=b"helper")
        marker = root / "executed"
        (site / "sitecustomize.py").write_text(f"open({str(marker)!r}, 'w').close()\n")
        refused(script, extra=search, message=b"Use -S")
        ok("-S", script, extra=search, expected=b"42\n")
        (site / "hook.pth").write_text(f"import os; open({str(marker)!r}, 'w').close()\n")
        refused("check", script, "--site-packages", site, message=b"hook.pth:1:")
        assert not marker.exists()

        # A file and an explicit root preserve package-relative imports without a launcher.
        pkg = root / "sample"
        pkg.mkdir()
        (pkg / "__init__.py").write_text("")
        (pkg / "__main__.py").write_text("from .values import answer\nprint(answer)\n")
        (pkg / "values.py").write_text("answer = 42\n")
        ok("run", "-q", pkg / "__main__.py", "--module-root", root, expected=b"42\n")

        # Previously supported loader flags must fail before build, cache or execution.
        script.write_text("print(42)\n")
        image = root / "image"
        image.write_bytes(b"preserved")
        refused("--emit-bundled-stdlib", message=b"unknown interpreter option")
        refused("-m", "main", message=b"--module-root")
        refused("build", "-m", "main", "-o", image, message=b"--module-root")
        refused(root, message=b".py file")
        bytecode = root / "compiled.pyc"
        bytecode.write_bytes(b"print(0)")
        refused(bytecode, message=b"bytecode")
        refused("check", bytecode, message=b"bytecode")
        refused("-", "-c", "print(1)", message=b"standard input")
        archive = root / "bundle.zip"
        archive.write_bytes(b"PK")
        refused(archive, message=b".py file")
        refused("build", script, "--extension-path", archive, "-o", image, message=b"directory")
        refused("-X", "cpu_count=2", "-c", "print(42)", message=b"unsupported -X")
        refused("-X", "faulthandler", "-c", "print(42)", message=b"unsupported -X")
        refused(script, extra={"PYTHONFAULTHANDLER": "1"}, message=b"PYTHONFAULTHANDLER")
        refused("-X", "tracemalloc", "-c", "print(42)", message=b"tracemalloc")
        refused(script, extra={"PYTHONTRACEMALLOC": "1"}, message=b"PYTHONTRACEMALLOC")
        refused("--include-module", "helper", script, message=b"--extension-path")
        for command, extra in (("check", []), ("build", ["-o", image]), ("run", [])):
            refused(command, script, "--include-module", "helper", *extra, message=b"--extension-path")
            refused(command, script, "--runtime-imports", *extra, message=b"Usage: imre check")
        refused("run", script, extra={"IMREFLAGS": "--include-module helper"}, message=b"--extension-path")
        assert image.read_bytes() == b"preserved"

        # Changing a previously accepted program must never execute stale code.
        ok(script, expected=b"42\n")
        script.write_text("if input() == 'yes':\n    exec(input())\nprint(42)\n")
        for args in ([script], ["-c", script.read_text()], ["check", script], ["build", script, "-o", image]):
            refused(*args, message=b":2:", stdin=b"no\n")
        assert image.read_bytes() == b"preserved"

        if sys.platform in ("darwin", "linux"):
            check_python_process_identity(imre, root, env)
        if sys.platform == "linux":
            check_raise_site_allocation(imre, root, run)
            check_io_compaction_allocation(imre, root, run)
            check_fixed_float_allocation(imre, root, run)

    print("Native command and script entry checks passed")


if __name__ == "__main__":
    main()
