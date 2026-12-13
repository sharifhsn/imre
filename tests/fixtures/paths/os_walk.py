from os import chdir, walk
from pathlib import Path

base = Path("walk-os")
pending = walk(base)
base.mkdir()
(base / "dir").mkdir()
(base / "dir" / "λ").write_text("ok")
(base / "link").symlink_to("dir")
(base / "broken").symlink_to("absent")

first, dirs, files = next(pending)
print(first, sorted(dirs), sorted(files))
dirs.clear()
dirs.append("link")
print(len(list(pending)))  # link is listed but isn't followed.

chdir(path=base)
for down in [True, False]:
    for root, dirs, files in walk(".//", down):
        print(root, sorted(dirs), sorted(files))

visits = []
for root, dirs, files in walk(".", followlinks=True):
    visits.append(root)
print(sorted(visits))

# Replace a directory with a link while suspended. The next pull rechecks
# the link and uses the current, caller-supplied order.
Path("next").mkdir()
lazy = walk(".")
first, dirs, files = next(lazy)
Path("next").rmdir()
Path("next").symlink_to("dir")
dirs.append("dir")
dirs.append("missing")
for root, dirs, files in lazy:
    print(root, files)

print(len(list(walk("broken"))))
invalid = walk("bad\0name")
try:
    next(invalid)
except ValueError as error:
    print(str(error))
print(len(list(invalid)))

try:
    chdir(b"./missing")
except FileNotFoundError as missing:
    print(str(missing))
chdir(b"..")
print((base / "dir" / "λ").read_text())
