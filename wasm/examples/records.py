# A small realistic program: parse log lines with re, aggregate them into
# dataclasses, and report as JSON.
import json
import re
from dataclasses import dataclass, field

LOG = """\
2026-12-07 10:00:01 GET /index.html 200 512
2026-12-07 10:00:02 GET /about.html 200 1024
2026-12-07 10:00:03 POST /api/items 201 64
2026-12-07 10:00:04 GET /missing 404 0
2026-12-07 10:00:05 GET /index.html 200 512
2026-12-07 10:00:06 POST /api/items 500 0
"""

LINE = re.compile(r"(\S+) (\S+) (GET|POST) (\S+) (\d{3}) (\d+)$")


@dataclass
class Route:
    path: str
    hits: int = 0
    bytes: int = 0
    statuses: list[int] = field(default_factory=list)


def main() -> None:
    routes: dict[str, Route] = {}
    for line in LOG.splitlines():
        match = LINE.match(line)
        if match is None:
            continue
        path = match.group(4)
        status = match.group(5)
        size = match.group(6)
        if path is None or status is None or size is None:
            continue
        route = routes.get(path)
        if route is None:
            route = Route(path)
            routes[path] = route
        route.hits += 1
        route.bytes += int(size)
        route.statuses.append(int(status))
    report: dict[str, dict[str, int]] = {}
    for r in sorted(routes.values(), key=lambda r: (-r.hits, r.path)):
        report[r.path] = {"hits": r.hits, "bytes": r.bytes, "errors": sum(1 for s in r.statuses if s >= 400)}
    text = json.dumps(report, indent=2)
    print(text)
    print(json.dumps({"total": sum(r.hits for r in routes.values())}))

main()
