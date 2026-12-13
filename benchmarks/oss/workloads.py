"""Stage real inputs and declare the complete outputs of each timed job."""

import csv
import gzip
import re
import shutil
from dataclasses import dataclass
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
    outputs: dict[str, str]
    stdin: Path | None = None
    in_place: tuple[Path, bytes] | None = None
    rust_inputs: tuple[Path, ...] = ()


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
    job = Job(name, [[]], outputs)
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
        job.in_place = work / "CMake.qhp", cmake_keywords(work)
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
    yield job
