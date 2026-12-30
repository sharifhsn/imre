"""Build siphashc and extract messages from the two pinned gettext catalogs."""

import ast
import shutil
from pathlib import Path

import extensions

STUB = Path(__file__).with_name("siphashc") / "siphashc.pyi"


def build_siphashc(compiler, pin, work, cache):
    src = work / "extension"
    for name, digest in pin["files"].items():
        path = src / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(cache.raw(pin["source"] + "/" + name, digest), path)

    # CPython, Imre and Rust link this same object. The limited API version
    # for the Python wrappers comes from siphashc's setup.py.
    kernel = src / "siphash.o"
    extensions.run(*extensions.CC, "-c", src / "siphash/siphash.c", "-o", kernel)
    _, cc = extensions.install(
        compiler, work, src / "siphashc.c", STUB, objects=[kernel], limited="0x030A0000"
    )
    return kernel, cc


def messages(catalog):
    """Read active entries in the order they appear, excluding the header."""
    for entry in catalog.strip().split("\n\n"):
        fields = {}
        # Adjacent quoted literals concatenate as they do in gettext.
        for line in entry.replace('\n"', ' "').split("\n"):
            if not line or line.startswith("#"):
                continue
            name, value = line.split(" ", 1)
            fields[name] = ast.literal_eval(value)
        if fields and fields["msgid"]:
            yield fields


# Weblate joins plural forms with two record separators (trans/util.py).
PLURAL_SEPARATOR = "\x1e\x1e"


def hash_inputs(messages, mode):
    for msg in messages:
        source = msg["msgid"]
        if mode == "content":
            if "msgid_plural" in msg:
                source += PLURAL_SEPARATOR + msg["msgid_plural"]
            yield source
            yield msg.get("msgctxt", "")
        elif mode == "target":
            if "msgstr" in msg:
                yield msg["msgstr"]
            else:
                forms = [msg["msgstr[0]"], msg["msgstr[1]"]]
                yield PLURAL_SEPARATOR.join(forms) if any(forms) else ""
        elif mode in ("raw", "msgid"):
            yield source
        else:
            raise ValueError(mode)
