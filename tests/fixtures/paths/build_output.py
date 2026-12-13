import argparse
import os
from pathlib import Path


def emit(output):
    try:
        folder = os.path.dirname(output)
        os.makedirs(folder, mode=0o700, exist_ok=True)
    except TypeError as e:
        print("folder", e)
    try:
        with open(output, "w") as stream:
            stream.write("result\n")
    except TypeError as e:
        print("file", e)
        return
    lines = []
    with open(output) as stream:
        lines = stream.readlines()
    print(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", "-o")
    emit(parser.parse_args(["-o", "out/build/header"]).output)
    emit(parser.parse_args([]).output)
    os.makedirs(Path("out/build"), exist_ok=True)
    try:
        os.makedirs(b"out/build")
    except FileExistsError as e:
        print(e)
    os.makedirs(b"new-dir/.")
    try:
        os.makedirs("created/invalid\x00")
    except ValueError as e:
        print(e)
