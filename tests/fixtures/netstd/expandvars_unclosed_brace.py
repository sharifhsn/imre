"""os.path.expandvars leaves the rest of the path alone after an unclosed "${" (CPython 3.14)."""
import os

os.environ["IMRE_NETSTD_A"] = "one"
for path in [
    "a${$IMRE_NETSTD_A",
    "${IMRE_NETSTD_A /x/$IMRE_NETSTD_A",
    "${IMRE_NETSTD_A}/x/${IMRE_NETSTD_A",
    "${}$IMRE_NETSTD_A",
    "$IMRE_NETSTD_A$",
    "$-$IMRE_NETSTD_A",
    "${IMRE_NETSTD_MISSING}/$IMRE_NETSTD_A",
]:
    print(os.path.expandvars(path))
os.environ["IMRE_NETSTD_A"] = "two"
print(os.path.expandvars("$IMRE_NETSTD_A"))
del os.environ["IMRE_NETSTD_A"]
print(os.path.expandvars("$IMRE_NETSTD_A"))
os.environ["HOME"] = "/tmp/imre-netstd-home"
print(os.path.expanduser("~/x"))
