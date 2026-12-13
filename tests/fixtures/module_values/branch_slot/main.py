import sys


def choose(label):
    print("branch", label)
    return label


if len(sys.argv) == 1:
    PREFIX = choose("plain")
else:
    PREFIX = choose("custom")


def prefix():
    return PREFIX


print(prefix())
