import sys


def choose(label):
    print("branch", label)
    return label


def prefix():
    return PREFIX


if len(sys.argv) == 1:
    PREFIX = choose("plain")
else:
    PREFIX = choose("custom")

print(prefix())
