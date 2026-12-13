import heapq
from pathlib import Path, PurePosixPath

# Raw string and component orders differ at punctuation and root separators.
names = ["a!", "a/b", "/", "//", "/a", "//a", "..", ".", "é/猫", "é!", "a", "a//b"]
paths = [Path(name) for name in names]
print([str(p) for p in sorted(paths)])
print([str(p) for p in sorted(paths, reverse=True)])
print(sorted(names, key=lambda s: Path(s)))
print(sorted(names, key=lambda s: Path(s), reverse=True))
print([str(p) for p in sorted([PurePosixPath(name) for name in names])])

print(Path("a/b") < Path("a!"), Path("a!") > PurePosixPath("a/b"))
print(Path("a//b") >= Path("./a/b"), PurePosixPath("a") <= Path("a/b"))
print((Path("a/b"), 2) > (Path("a//b"), 1))

pairs = [(Path("a"), (Path(name), i)) for i, name in enumerate(names)]
print([item[1][1] for item in sorted(pairs)])
paths.sort()
print([str(p) for p in paths])

print(paths.index(Path("a//b")))
heapq.heapify(paths)
print(str(heapq.heappop(paths)))
