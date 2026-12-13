"""Count major ty findings in a stream of GitLab diagnostics."""

import json
import sys


def count_major(path: str) -> int:
    with open(path, encoding="utf-8") as stream:
        rows = (json.loads(line) for line in stream)
        return sum(1 for row in rows if row["severity"] == "major")


if __name__ == "__main__":
    print(count_major(sys.argv[1]))
