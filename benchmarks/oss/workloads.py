"""Stage real inputs and declare the complete outputs of each timed job."""

import csv
import errno
import gzip
import json
import re
import shutil
import subprocess
from dataclasses import dataclass, field
from hashlib import sha256
from pathlib import Path

import gpu

LPA = (
    "pangenome/odgi/fb43f0817d8f3b81ce854f111d6daed8c4c8cbf4/test/LPA.gfa",
    "9017b433f35b604bdcafd9339318f1649585bceda4ccf263f1ee1f16adf0cdf3",
)
PANGENOMES = {
    "poales": (
        "hubner-lab/MineGraph/b8c9ebfd7511d968d8f2ce763a39a83f2242d473/data/subgraph.gfa.gz",
        "2e910a52fbe656ec46b145f0f21d869653fcd9e30ce4e3a36f95058eba4a420e",
    ),
    "mhc": (
        "at-cg/PHI/910f42890ff79837d6a89a504cb04fd4b553b0b8/test/MHC_4.gfa.gz",
        "d4e37769721af8a50f278e783f502584214386e577cbda31b578c44cb64ddfe7",
    ),
}


@dataclass
class Job:
    name: str
    calls: list[list[str]]
    outputs: dict[str, str | None]  # None requires the input file to be removed.
    stdin: Path | None = None
    in_place: dict[str, bytes] = field(default_factory=dict)
    rust_inputs: tuple[Path, ...] = ()
    env: dict[str, str] = field(default_factory=dict)
    cwd: Path | None = None
    stderr: str = ""
    status: int = 0
    absolute_path_output: str | None = None
    creates_directory: Path | None = None


def graph_inputs(work, name, cache):
    """Stage LPA at two scales, then each larger upstream graph without replication."""
    source = work / "LPA.gfa"
    shutil.copyfile(cache.raw(*LPA), source)
    yield "small", name, graph_input(source, name)
    yield "large", f"{name}-64x", replicate_lpa(source, name, 64)
    for key, pin in PANGENOMES.items():
        source = work / f"{key}.gfa"
        with gzip.open(cache.raw(*pin)) as inp, source.open("wb") as out:
            shutil.copyfileobj(inp, out)
        yield key, f"{name}-{key}", graph_input(source, name)


def graph_input(source, name):
    if name == "graphaligner":
        return source
    dest = source.with_suffix(".txt")
    with source.open(encoding="ascii") as inp, dest.open("w", encoding="ascii") as out:
        for line in inp:
            if line.startswith("L\t"):
                row = line.split("\t", 4)
                print(row[1], row[3], file=out)
    return dest


def replicate_lpa(source, name, copies):
    records = [
        line.split("\t")
        for line in source.read_text(encoding="ascii").splitlines()
        if line.startswith(("S\t", "L\t"))
    ]
    width = max(int(row[1]) for row in records if row[0] == "S")
    dest = source.parent / f"{name}-{copies}x.txt"
    with dest.open("w", encoding="ascii") as out:
        for i in range(copies):
            for row in records:
                if name == "odgi":
                    if row[0] == "L":
                        print(
                            i * width + int(row[1]), i * width + int(row[3]), file=out
                        )
                else:
                    fields = row.copy()
                    fields[1] = f"g{i}n{row[1]}"
                    if row[0] == "L":
                        fields[3] = f"g{i}n{row[3]}"
                    print("\t".join(fields), file=out)
    return dest


def cmake_keywords(work):
    # The generated CMake.qhp is not checked in. Recreate the keyword
    # section from the command and variable manuals used to build it.
    lines = ['<QtHelpProject version="1.0">', "<filterSection>", "<keywords>"]
    for manual in ("cmake-commands.7.rst", "cmake-variables.7.rst"):
        text = (work / manual).read_text(encoding="utf-8")
        for kind, name in re.findall(
            r"^   /(command|variable)/([\w-]+)$", text, re.MULTILINE
        ):
            ref = f"{kind}/{name}.html#{kind}:{name}"
            lines.append(f'    <keyword name="{kind}" ref="{ref}"/>')
    lines.extend(["</keywords>", "</filterSection>", "</QtHelpProject>"])
    return ("\n".join(lines) + "\n").encode()


def kaldi_text(work):
    # Use disjoint TED talks for vocabulary and held-out text.
    csv.field_size_limit(2**23)
    vocab = set()
    with (
        (work / "transcripts.csv").open(encoding="mac_roman", newline="") as inp,
        (work / "text").open("w", encoding="ascii") as out,
    ):
        for i, talk in enumerate(csv.DictReader(inp)):
            if i == 640:
                break
            text = talk["transcript"].replace("’", "'")
            for sentence in re.split(r"[.!?\n]", text):
                words = re.findall(r"[A-Z]+(?:'[A-Z]+)?", sentence.upper())
                if i < 128:
                    vocab.update(words)
                elif words:
                    print(" ".join(words), file=out)
    (work / "vocab").write_text("\n".join(sorted(vocab)) + "\n", encoding="ascii")


def kaldi_scores(work):
    # The Broadcast News recipe generates its own score file. Approximate
    # its utterance names and vary the sign and size of each decimal score.
    with (work / "ratio").open("w", encoding="ascii") as out:
        for i in range(262_144):
            kind = "speech" if i % 4 else "music"
            score = (i * 7919 % 20_000 - 10_000) / 1000
            print(f"bn{i // 256}-{kind}-{i % 256 + 1}", f"{score:.3f}", file=out)


def transcripts(source, dest):
    # The public TED corpus uses Mac Roman. Approximate TED-LIUM's separated
    # suffixes without modifying the script or claiming to reproduce its STM.
    csv.field_size_limit(2**23)
    with (
        source.open(encoding="mac_roman", newline="") as inp,
        dest.open("w", encoding="utf-8") as out,
    ):
        for talk in csv.DictReader(inp):
            for text in re.split(r"(?<=[.!?])\s+|[\r\n]+", talk["transcript"]):
                text = " ".join(text.replace("’", "'").split())
                if text:
                    text = re.sub(
                        r"(?<=[a-z])('(?:s|t|d|ll|re|ve|m)\b)",
                        r" \1",
                        text,
                        flags=re.IGNORECASE,
                    )
                    print(text, file=out)


def verkko_alignments(work, long_paths=False):
    def gaf(i, path, quality):
        return f"r{i}\t100\t0\t100\t+\t{path}\t100\t0\t100\t99\t100\t{quality}\n"

    reads = range(120_000 if long_paths else 40_000)
    (work / "selected").write_text("".join(f"r{i}\n" for i in reads if i % 11))
    (work / "gaps").write_text("".join(f"r{i}\t>A<B\n" for i in reads[::7]))
    if long_paths:
        # Overlapping walks of 4 to 20 nodes, with a cut every 31 nodes.
        nodes = [f"{'<' if n % 3 else '>'}n{n}" for n in range(4096)]
        walks = ["".join(nodes[i : i + 4 + i % 17]) for i in range(len(nodes) - 19)]
        patched = "".join(
            gaf(n + 1, nodes[n] + "_cut1", 60) for n in range(0, len(nodes), 31)
        )
    else:
        walks = [">A<B", ">A<C", ">A<C"]
        patched = gaf(1, ">A>B_cut", 60)
    (work / "patched").write_text(patched)
    with (work / "original").open("w") as out:
        out.writelines(gaf(i, walks[i % len(walks)], 19 + i % 5) for i in reads)


def utterance_manifest(work):
    # Repeated durations exercise both sort-key and heap tie breaking.
    with (
        (work / "wav.scp").open("w", encoding="utf-8") as manifest,
        (work / "durations").open("w", encoding="ascii") as lengths,
    ):
        for i in range(25_000):
            key = f"spk{i % 97:02d}-utt{i:05d}"
            print(key, f"音声/{key}.wav", file=manifest)
            print(key, (i * 433 % 2017) / 8, file=lengths)


def prepare(spec, work, cache):
    owner, project, rev, _ = spec["source"].split("/", 3)
    repo = f"{owner}/{project}"
    name = spec["name"]
    if repo in gpu.ARCHIVES:
        calls, outputs = gpu.prepare(repo, rev, work, cache.fetch)
        outputs["stdout"] = sha256(b"").hexdigest()
        yield Job(name, calls, outputs)
        return
    if name in ("graphaligner", "odgi"):
        for key, label, path in graph_inputs(work, name, cache):
            args = (
                [path.name, "out.gfa", "names.txt"]
                if name == "graphaligner"
                else ["-a", path.name]
            )
            hashes = {"stdout": sha256(b"").hexdigest(), **spec[key]}
            yield Job(label, [args], hashes, rust_inputs=(path,))
        return

    for item in spec.get("input", []):
        path = cache.raw(item["source"], item["sha256"])
        shutil.copyfile(path, work / Path(item["source"]).name)
    outputs = {"stdout": spec.get("stdout", sha256(b"").hexdigest())}
    outputs.update(spec.get("files", {}))
    job = Job(
        name,
        [spec.get("args", [])],
        outputs,
        status=spec.get("exit_status", 0),
        stderr=spec.get("stderr", ""),
    )
    if name == "binaryen":
        job.calls = [["optimize-instructions-mvp.wast"]]
    elif name == "cpython-md5":
        job.calls = [[Path(spec["input"][0]["source"]).name]]
    elif name == "llvm":
        job.calls = [
            [f"--format={fmt}", "lto.exports", fmt] for fmt in ("linux", "mac", "win")
        ]
    elif name == "cmake":
        job.calls = [["."]]
        job.in_place["CMake.qhp"] = cmake_keywords(work)
    elif name == "kaldi-filt":
        kaldi_text(work)
        job.calls = [["vocab", "text"]]
    elif name == "kaldi-scores":
        kaldi_scores(work)
        job.calls = [["ratio"]]
    elif name == "verkko":
        files = ("selected", "gaps", "patched", "original")
        paths = tuple(work / file for file in files)
        for label, key in [(name, "stdout"), (name + "-walks", "walks_stdout")]:
            verkko_alignments(work, long_paths=label != name)
            yield Job(label, [[*files, "20"]], {"stdout": spec[key]}, rust_inputs=paths)
        return
    elif name == "bazel-sha256":
        job.calls = [[Path(spec["input"][0]["source"]).name, "digest"]]
    elif name == "blender-tabs":
        job.stdin = work / "tabs.cc"
        job.stdin.write_text(
            "".join(
                f"int get_{i}() {{\n\treturn\t{i};\t// Étape {i} \t\n}}\n\n"
                for i in range(2048)
            ),
            encoding="utf-8",
        )
    elif name == "esp-libgcc":
        # Build an ELF symbol table for the real objdump. No target code runs.
        symbols = (
            '.section .iram0.text,"ax"\n__udivdi3: .byte 0\n'
            '.section .dram0.data,"aw"\n__clz_tab: .byte 1\n'
            '.section .flash.text,"ax"\n__adddf3: .byte 2\n'
        )
        symbols += "".join(f"helper_{i}: .byte 0\n" for i in range(4096))
        subprocess.run(
            ["as", "-o", work / "image.o"], input=symbols.encode(), check=True
        )
        job.calls = [
            ["--objdump", "objdump", "--elf-file", "image.o", "--double-in", "flash"]
        ]
    elif name == "godot-ci":
        job.calls = [["build.log"]]
        (work / "build.log").write_text(
            "Compiling module...\n" * 16384
            + "\x1b[31mERROR: LeakSanitizer:\x1b[0m detected memory leaks\n"
            + "Direct leak of 16 bytes\n#1 0x1234 (<unknown module>)\n#4 0xabcd\n"
            + "Indirect leak of 8 bytes\n#1 0x4321 libdriver.so\n",
            encoding="ascii",
        )
    elif name == "godot-copyright":
        job.in_place = {
            "sample.cpp": b"\n/**********/\n/* old */\n\n"
            + b"// Keep this comment.\n" * 1024,
            "node.h": b"\n#pragma once\n",
        }
        job.calls = [list(job.in_place)]
    elif name == "godot-format":
        body = "".join(f"int item_{i} = {i};\t\r\n" for i in range(8192))
        job.in_place = {
            "src.cpp": body.encode("utf-8-sig"),
            "sample.csproj": b"<Project> \n</Project>\n",
        }
        job.calls = [list(job.in_place)]
    elif name == "godot-headers":
        body = b"".join(f"int item_{i}();\n".encode() for i in range(1024))
        job.in_place = {
            "legacy.h": b"#ifndef OLD_H\n#define OLD_H\n" + body + b"#endif\n",
            "missing.h": b"/**********\n * header\n */\n\n" + body,
        }
        job.calls = [list(job.in_place)]
    elif name == "grpc-leaks":
        job.stdin = work / "refs.log"
        with job.stdin.open("w", encoding="ascii") as log:
            for i in range(8192):
                print(f"error.cc:37] a{i}: create", file=log)
                print(f"error.cc:42] realloc a{i} -> b{i}", file=log)
                if i % 3000:
                    print(f"error.cc:45] b{i}: 1 -> 0", file=log)
                print("transport.cc:32] connection closed", file=log)
    elif name == "meson-clean":
        job.calls = [["build", "o"]]
        for i in range(16):
            folder = f"build/lib{i}/src"
            (work / folder).mkdir(parents=True)
            for ext in ("c", "o"):
                path = f"{folder}/entry.{ext}"
                data = f"{i}\n".encode()
                job.in_place[path] = data
                job.outputs[path] = sha256(data).hexdigest() if ext == "c" else None
    elif name == "meson-tag":
        (work / "version.in").write_bytes(b'#define VERSION "@VERSION@"\n')
        job.calls = [
            [
                "version.in",
                "version.h",
                "unknown",
                ".",
                "@VERSION@",
                r"v(.*)",
                "printf",
                "v2.0.0-10-gdeadbeef\n",
            ]
        ]
    elif name == "meson-config":
        source = (work / "ac_converter.py").read_text(encoding="utf-8")
        names = re.findall(r"'(HAVE_\w+)':", source)
        names.extend(
            [
                "HAVE_SYS_TYPES_H",
                "HAVE_STDLIB_H",
                "HAVE_OTHER",
                "SIZEOF_VOID_P",
                "SIZEOF_SIZE_T",
            ]
        )
        (work / "config.h.meson").write_text(
            "\n" + "".join(f"#mesondefine {token}\n" for token in names)
        )
        job.calls = [["config.h.meson"]]
    elif name == "lwip-sarif":
        warnings = [{"defaultConfiguration": {"level": "warning"}}]
        errors = [{"defaultConfiguration": {"level": "error"}}]
        runs = [
            {
                "tool": {"driver": {"rules": warnings + errors}},
                "results": [{"ruleIndex": 0, "rule": {"index": 1}}] * 4096,
            },
            {
                "tool": {
                    "driver": {"rules": []},
                    "extensions": [{"rules": errors + warnings}],
                },
                "results": [{"rule": {"index": 1}}] * 4096
                + [{}, {"rule": {"index": 7}}],
            },
        ]
        (work / "report.sarif").write_text(json.dumps({"runs": runs}), encoding="utf-8")
        job.calls = [["report.sarif"]]
    elif name == "zephyr-errno":
        job.env = {"ZEPHYR_BASE": ".", "ZEPHYR_SDK_INSTALL_DIR": "."}
        codes = [f"#define {name} {n}\n" for n, name in sorted(errno.errorcode.items())]
        for header, rows in (
            ("lib/libc/minimal/include/errno.h", codes),
            (
                "gnu/arm-zephyr-eabi/arm-zephyr-eabi/include/sys/errno.h",
                reversed(codes),
            ),
        ):
            path = work / header
            path.parent.mkdir(parents=True)
            path.write_text("".join(rows), encoding="ascii")
    elif name == "systemd-gperf":
        (work / "names").write_text("".join(f"CODE_{i}\n" for i in range(1000)))
        job.calls = [["error", "ERR_", "names", "<stddef.h>", '"errors.h"']]
        yield job
        # Reproduce generate-arphrd-list.sh with Clang's sorted macro order.
        header = (work / "if_arp.h").read_text(encoding="ascii")
        names = sorted(re.findall(r"^#define[ \t]+ARPHRD_(\w+)", header, re.M))
        (work / "arphrd-list.txt").write_text("\n".join(names) + "\n", encoding="ascii")
        job = Job(
            "systemd-arphrd",
            [["arphrd", "ARPHRD_", "arphrd-list.txt", "<linux/if_arp.h>"]],
            {"stdout": spec["arphrd_stdout"]},
        )
    elif name == "llvm-microtasks":
        job.calls = [["--max_args", "16", "--output", "cases.h"]]
    elif name == "micropython":
        # The generator itself contains quotes, backslashes and blank lines.
        shutil.copyfile(cache.raw(spec["source"], spec["sha256"]), work / "text")
        job.calls = [["text"]]
    elif name == "espnet-split":
        utterance_manifest(work)
        job.calls = [["--lengths", "durations", "wav.scp", *spec["files"]]]
    elif name == "glib-data":
        source = cache.raw(spec["source"], spec["sha256"]).read_bytes()
        (work / "data").write_bytes(source * 2048 + b"\xff\r\n\xc3\xa9\xe2\x82")
        job.calls = [["data", "source", "out.c"]]
        yield job
        for item in spec["input"]:
            header = Path(item["source"])
            dest = f"{header.stem}_as_data.h"
            yield Job(
                f"glib-{header.stem}",
                [[header.name, f"{header.stem}_code", dest]],
                {"stdout": outputs["stdout"], dest: item["output_sha256"]},
            )
        return
    elif name == "v8-asm":
        job.calls = [["x86-64.s", "inline.cc"]]
    elif name == "lldb-enum":
        job.calls = [["Dwarf.def", "--output", "include/SBLanguages.h"]]
    elif name == "espnet":
        job.stdin = work / "transcripts.txt"
        transcripts(work / "transcripts.csv", job.stdin)
    elif name == "vg":
        reads = (work / "sim.fq").read_bytes().splitlines(keepends=True)[1::4]
        (work / "reads.txt").write_bytes(b"".join(reads))
        job.calls = [["-i", "reads.txt", "-q", "I", "-n", "vg"]]
    elif name == "sra-tools":
        job.stdin = work / "sample1.fa.fastq.sam"
        yield job
        # Keep the SAM header once. The larger job exposes per-record costs.
        data = job.stdin.read_bytes()
        records = b"".join(
            line for line in data.splitlines(keepends=True) if not line.startswith(b"@")
        )
        large = work / "repeat.sam"
        with large.open("wb") as stream:
            stream.write(data)
            for _ in range(31):
                stream.write(records)
        job = Job(name + "-32x", [[]], {"stdout": spec["scaled_stdout"]}, large)
    elif name == "autocycler-summary":
        (work / "wiki").write_text(
            "## Assembly\n* [[Step 1: Load reads]]\n* [[Résumé]]\n"
        )
    elif name == "blender-bytes":
        numbers = ",".join(map(str, bytes(range(256)) * 128))
        (work / "icon.c").write_text("const char icon[] = {" + numbers + ",0};\n")
    elif name == "blender-comments":
        job.stdin = work / "comments"
        job.stdin.write_text("int n; // début\n  // alpha\n  // beta\n" * 2048)
    elif name == "clang-scan":
        (work / "scan.log").write_text(
            (
                "1 2 3 4 5 6 0.125 (50%) Analyzer total time\n"
                "7 The # of steps executed\n2 warnings generated.\n"
            )
            * 4096
        )
    elif name == "duckdb-extensions":
        job.creates_directory = work / "out"
        for group in ("release-core", "a", "b"):
            root = work / "artifacts" / f"{group}-extensions-test"
            for path in ("v1/j/δ", "v1/j-long", "v2/json"):
                dest = root / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(group.encode() + bytes(range(256)))
            if group == "release-core":
                (root / "v2/icu").write_bytes(b"core")
    elif name == "duckdb-html":
        src = work / "src/common/tree_renderer"
        src.mkdir(parents=True)
        (work / "html_template.html").rename(src / "html_template.html")
        (work / "src/include/duckdb/common/tree_renderer").mkdir(parents=True)
        job.absolute_path_output = "stdout"
    elif name == "esp-softfloat":
        (work / "symbols").write_text(
            "".join(f"{i:08x} T foo_{i}\n" for i in range(8192))
            + "\n00000020 T __subsf3\n00000030 T __muldf3\n"
        )
    elif name in {"galaxy-fasta", "galaxy-length"}:
        (work / "in").write_text(
            "".join(f">seq{i} test\nACGT\n{'A' * (i % 11)}\n" for i in range(8192))
        )
    elif name == "galaxy-fastq":
        (work / "in").write_text(
            "".join(f"read{i}\tGTCA\t!!!!\n" for i in range(8192)) + "bad\n"
        )
    elif name == "gcc-param":
        (work / "help").write_text(
            "  --param=inline-insns=  Limit inline instructions.\n"
            "  --param=x86-foo=  Target specific.\n"
            "  --param=branch-cost=  Cost of a branch.\n"
        )
        (work / "params.texi").write_text("@item inline-insns\n@itemx stale\n")
    elif name == "grpc-includes":
        (work / "src/core").mkdir(parents=True)
        (work / "src/core/local.h").touch()
        job.in_place["src/core/sample.cc"] = (
            b'#include "local.h" // comment\n#include "external.h"\n'
        )
    elif name == "grpc-tracers":
        (work / "src/core").mkdir(parents=True)
        (work / "doc").mkdir()
        (work / "src/core/trace.c").write_text(
            'GRPC_TRACER_INITIALIZER(true, "channel")\nGRPC_TRACER_INITIALIZER(false, "ping")\n'
        )
        (work / "doc/environment_variables.md").write_text("channel\nping\n")
    elif name == "libadwaita-palette":
        (work / "src/stylesheet").mkdir(parents=True)
        (work / "_palette.scss").rename(work / "src/stylesheet/_palette.scss")
        job.cwd = work / "doc/tools"
    elif name == "libvirt-merge":
        (work / "base").write_text(
            "[Unit]\nDescription=Daemon\n[Service]\nExecStart=/usr/sbin/libvirtd\n"
            "[Install]\nWantedBy=multi-user.target\n"
        )
        (work / "extra").write_text(
            "[Service]\nRestart=always\n[Unit]\nAfter=network.target\n"
        )
    elif name == "numpy-docs":
        job.in_place["doc.tex"] = (
            b"\\section{numpy.fft}\r\ntext\n\\paragraph{numpy.random}\n\\subsection{other}\n"
            * 2048
        )
    elif name == "pytorch-hsa":
        for gpu_name in ("gfx942", "gfx950"):
            folder = work / "hsa" / gpu_name / "fmha_v3_bwd"
            folder.mkdir(parents=True)
            (folder / "z-1.co").write_bytes(bytes(range(256)) * 64)
            (folder / "a.co").write_bytes(bytes(range(17)))
    elif name == "pytorch-ref":
        job.env = {"GITHUB_REF": "refs/heads/dev/π", "GITHUB_OUTPUT": "output"}
        job.in_place["output"] = b"preexisting=yes\n"
    elif name == "pytorch-wrap":
        for path in (
            "torch/a.h",
            "torch/data/π.hpp",
            "torch/csrc/stable/a.h",
            "pybind11/q.h",
        ):
            (work / "include" / path).parent.mkdir(parents=True, exist_ok=True)
            job.in_place["include/" + path] = b"#pragma once\n// keep\r\n"
    elif name == "ucsc-bed12":
        job.stdin = work / "input"
        job.stdin.write_text(
            (
                "chr1\t215\t1032\tBAC-A\t500\t+\t2\t215,1000,\t40,32,\n"
                "chr2\t0\t1\tBAC-B\t0\t-\t1\t0\t1\n"
            )
            * 4096
        )
    elif name == "wireshark-ignore":
        job.stdin = work / "paths"
        job.stdin.write_text(
            "".join(
                f"packaging/{i}.py\nepan/dissectors/packet-{i}.c\n" for i in range(2048)
            )
            + "cli_main.c\nepan/dissectors/packet-http.c\n"
        )
    elif name in {"zephyr-strerror", "zephyr-strsignal"}:
        job.absolute_path_output = "build/out.h"
    yield job
