"""Offline transport for the staged uv catalog. No network operations are available."""


class OfflineResponse:
    text: str

    def __init__(self, text: str):
        self.text = text

    def raise_for_status(self) -> None:
        pass


class AsyncClient:
    text: str
    expected_url: str
    requests: int

    def __init__(self, text: str, expected_url: str):
        self.text = text
        self.expected_url = expected_url
        self.requests = 0

    async def get(self, url: str) -> OfflineResponse:
        if url != self.expected_url or self.requests:
            raise AssertionError("expected one CPython release index request")
        self.requests += 1
        return OfflineResponse(self.text)
