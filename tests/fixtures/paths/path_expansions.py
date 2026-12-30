"""Substitute once and preserve text or bytes, including unusual spellings."""

import os
from pathlib import Path

os.environ["HOME"] = "/tmp/home///"
os.environ["IMRE_WORD"] = "猫"
os.environ["IMRE_REF"] = "$IMRE_WORD"
for value in ["~", "~/", "~/here", "~/~", "prefix/~", "~imre_no_user_82a__/test"]:
    print(os.path.expanduser(value))
    print(os.path.expanduser(value.encode()))
for value in [
    "$IMRE_WORD",
    "${IMRE_WORD}",
    "${IMRE_WORD",
    "$IMRE_REF",
    "$$IMRE_WORD",
    "$IMRE_WORD-X",
    "$IMRE_WORDé",
    "${oops$IMRE_WORD",
    "x$IMRE_WORD/$IMRE_WORD",
]:
    print(os.path.expandvars(value))
    print(os.path.expandvars(value.encode()))
os.environ["HOME"] = ""
print(
    os.path.expanduser("~"), os.path.expanduser("~/"), os.path.expanduser(Path("~/x"))
)

os.environ["HOME"] = "/"
print(os.path.expanduser("~"), os.path.expanduser("~/tmp"))
os.environ["IMRE_VALUE_12"] = ""
os.environ["IMRE-KEY"] = "dash"
os.environ["IMRE_猫"] = "unicode"
print(os.path.expandvars("=${IMRE_VALUE_12}!$${IMRE-KEY}/${IMRE_猫}"))
print(os.path.expandvars(path=Path("$IMRE_REF")))
print(os.path.expandvars(b"\xff$IMRE_WORD\xff"))
print(os.path.expanduser(path=b"~//\xff"))
try:
    os.path.expanduser("~bad\x00account")
except ValueError as exc:
    print(str(exc))
