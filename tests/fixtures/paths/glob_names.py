from glob import glob
from pathlib import Path
import os

os.mkdir(b"tree/.hidden")
os.mkdir(mode=0o700, path=Path("tree/visible"))
Path("tree/.hidden/f.json").write_text("hidden")
Path("tree/visible/f.json").write_text("visible")
Path("tree/link").symlink_to("visible")

print(os.path.isdir(s=b"tree/link"), os.path.isdir(Path("input.txt")))
print(os.path.isdir("tree/dangling.json"), os.path.isdir("invalid\x00"))
try:
    os.mkdir("no-such-dir/child")
except FileNotFoundError as e:
    print(repr(e.filename))
try:
    os.mkdir(b"tree//visible")
except FileExistsError as e:
    print(repr(e.filename))
try:
    os.mkdir("invalid\x00")
except ValueError as e:
    print(e)

print(sorted(glob("tree/*.json")))
print(glob("tree/dangling.json"))
print(glob("missing/*.txt"))
print(sorted(glob("tree/**/*.json", recursive=True)))
print(sorted(glob("tree/**/.*", recursive=True)))
print(sorted(glob(include_hidden=True, pathname="./tree/**/?.json", recursive=True)))
print(sorted(glob("tree/**/f.json", recursive=True)))
os.chdir("tree")
print(sorted(glob("**/*.json", recursive=True)))
