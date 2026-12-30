"""Prepare or verify local Codon builds. Timings and validation runs are never cached."""

import hashlib
import json
import platform
import shutil

from benchmark import sha256


def codon_identity(compiler, hashes, flags):
    """Bind an optional local build directory to the installed toolchain."""
    lib = compiler.parent.parent / "lib/codon"
    standard = hashlib.sha256()
    for source in sorted((lib / "stdlib").rglob("*.codon")):
        standard.update(str(source.relative_to(lib)).encode() + b"\0")
        standard.update(bytes.fromhex(sha256(source)))
    return {
        "compiler": hashes[str(compiler)],
        "libraries": {str(p): hashes[str(p)] for p in lib.glob("libcodon*.so")},
        "stdlib": standard.hexdigest(),
        "machine": platform.machine(),
        "flags": flags,
    }


def cached_build(folder, key, binary, compile_binary):
    """An existing record must match. Rebuild in a new directory if inputs change."""
    saved = folder / "build.json"
    executable = folder / "codon"
    if saved.exists():
        record = json.loads(saved.read_text())
        if record["key"] != key:
            raise ValueError(f"stale Codon build {saved}")
        result = record["result"]
        if result["returncode"] == 0:
            if sha256(executable) != record["binary"]:
                raise ValueError(f"changed Codon executable {executable}")
            shutil.copy(executable, binary)
        elif result["returncode"] != 1 or not result["diagnostic"]:
            raise ValueError(f"invalid Codon failure record {saved}")
        return dict(result, reused=True, build_sha256=sha256(saved))
    result = compile_binary()
    if result["returncode"] == 0 or (
        result["returncode"] == 1 and result["diagnostic"]
    ):
        folder.mkdir(parents=True, exist_ok=True)
        record = {"key": key, "result": result}
        if result["returncode"] == 0:
            shutil.copy(binary, executable)
            record["binary"] = sha256(executable)
        with saved.open("x") as stream:
            json.dump(record, stream, indent=2)
        return dict(result, reused=False, build_sha256=sha256(saved))
    return result
