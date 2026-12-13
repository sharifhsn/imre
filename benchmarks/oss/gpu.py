"""Inputs and independent output checks for two GPU header generators."""

import io
import re
import tarfile
from hashlib import sha256
from pathlib import Path

ARCHIVES = {
    "harfbuzz/harfbuzz": "71f1286524e45d7f1934e8863b0ca92ecd15ef1068a7283e52e28db51d3b0fcf",
    "ggml-org/llama.cpp": "0ca40c45f4eabe0ad50469a6bd65b546952083f4cd66c1e644e9ea883dbf283d",
}


def prepare(
    repo: str, rev: str, work: Path, fetch
) -> tuple[list[list[str]], dict[str, str]]:
    archive = fetch(f"https://codeload.github.com/{repo}/tar.gz/{rev}", ARCHIVES[repo])
    hb = repo == "harfbuzz/harfbuzz"
    prefix = "src/" if hb else "ggml/src/ggml-opencl/"
    rules = "meson.build" if hb else "CMakeLists.txt"
    pattern = r"hb-gpu-[\w.-]+" if hb else r"kernels/\w+\.cl"
    assets = {}
    with tarfile.open(archive, "r|gz") as tar:
        for entry in tar:
            name = entry.name.partition("/")[2]
            if entry.isfile() and name.startswith(prefix):
                name = name[len(prefix) :]
                if name == rules or re.fullmatch(pattern, name):
                    assets[name] = tar.extractfile(entry).read()

    # Follow the upstream order, including the default Adreno kernel list.
    build = assets[rules].decode()
    if hb:
        pairs = re.findall(r"\[ '(hb-gpu-[\w.-]+)',\s+'(hb-gpu-[\w.-]+\.hh)' \]", build)
    else:
        groups = re.findall(
            r"(?:set\(|list\(APPEND )GGML_OPENCL_KERNELS\s+([^)]*)", build
        )
        names = " ".join(groups).split()
        if not all(re.fullmatch(r"\w+", name) for name in names):
            raise ValueError("Unexpected OpenCL kernel name")
        pairs = [(f"kernels/{name}.cl", f"{name}.cl.h") for name in names]
    count = 16 if hb else 297
    if len(pairs) != count or len({header for _, header in pairs}) != count:
        raise ValueError(f"Expected {count} distinct headers in {repo}")

    (work / "inputs").mkdir()
    (work / "headers").mkdir()
    if hb:
        (work / "copies").mkdir()
    calls = []
    outputs = {}
    for shader, header in pairs:
        src = f"inputs/{Path(shader).name}"
        dst = f"headers/{header}"
        data = assets[shader]
        (work / src).write_bytes(data)
        if hb:
            calls.append([dst, "copies", src])
            outputs[dst] = sha256(assets[header]).hexdigest()
            outputs[f"copies/{header}"] = outputs[dst]
        else:
            calls.append([src, dst])
            lines = io.StringIO(data.decode(), newline=None)
            expected = "".join('R"(' + line + ')"\n' for line in lines)
            outputs[dst] = sha256(expected.encode()).hexdigest()
    return calls, outputs
