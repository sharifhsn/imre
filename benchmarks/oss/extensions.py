"""Install the same C extension for the two Python engines in an OSS job."""

import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path

CC = ("cc", "-O3", "-fPIC")


def run(*command):
    return subprocess.check_output(command, timeout=60)


def cpython_headers():
    candidates = (
        sysconfig.get_path("include"),
        sysconfig.get_path("platinclude"),
        Path(sysconfig.get_config_h_filename()).parent,
        *sysconfig.get_config_vars("INCLUDEPY", "CONFINCLUDEPY"),
    )
    includes = dict.fromkeys(Path(p) for p in candidates if p)
    for header in ("Python.h", "pyconfig.h"):
        if not any((p / header).is_file() for p in includes):
            raise SystemExit(
                f"Missing {header}. Install development headers for {sys.executable}"
            )
    return [f"-I{p}" for p in includes if p.is_dir()]


def install(compiler, work, source, stub, *, flags=(), objects=(), limited=None):
    name = stub.stem
    shared = work / (name + sysconfig.get_config_var("EXT_SUFFIX"))
    abi = [f"-DPy_LIMITED_API={limited}"] if limited else []
    free_threaded = sysconfig.get_config_var("Py_GIL_DISABLED")
    cp_abi = ["-DPy_GIL_DISABLED=1"] if free_threaded else abi
    link = (
        ["-bundle", "-Wl,-undefined,dynamic_lookup"]
        if sys.platform == "darwin"
        else ["-shared"]
    )
    cc = (*CC, *flags)
    run(*cc, *cp_abi, *cpython_headers(), *link, source, *objects, "-o", shared)

    sdk = work / "sdk"
    sdk.mkdir()
    (sdk / "Python.h").write_bytes(run(compiler, "extension-header"))
    obj = sdk / (name + ".o")
    run(*cc, *abi, "-I", sdk, "-c", source, "-o", obj)
    run("ar", "rcs", work / (name + ".imre.a"), obj, *objects)
    shutil.copyfile(stub, work / stub.name)
    return obj, run(CC[0], "--version").decode().splitlines()[0]
