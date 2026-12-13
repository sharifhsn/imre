"""Run uv's staged finder and renderer with a local CPython release index."""

import asyncio
import sys
from pathlib import Path

from catalog import CPythonFinder, render
from httpx import AsyncClient

client = AsyncClient(Path(sys.argv[1]).read_text(encoding="utf-8"), CPythonFinder.NDJSON_URL)
downloads = asyncio.run(CPythonFinder(client).find())
if client.requests != 1:
    raise AssertionError("expected one CPython release index request")
render(downloads)
