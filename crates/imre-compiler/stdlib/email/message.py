"""Ordered message headers for email and HTTP."""
from __future__ import annotations


def _valid_field_name(name: str) -> bool:
    for char in name:
        if char == ":" or not 33 <= ord(char) <= 126:
            return False
    return bool(name)


class Message:
    _headers: list[tuple[str, str]]
    _charset: object
    _unixfrom: str | None
    _payload: str

    def __init__(self) -> None:
        self._headers = []
        self._charset = None
        self._unixfrom = None
        self._payload = ""

    def get_charset(self) -> object:
        return self._charset

    def set_raw(self, name: str, value: str) -> None:
        self._headers.append((name, value))

    def set_unixfrom(self, unixfrom: str) -> None:
        self._unixfrom = unixfrom

    def get_unixfrom(self) -> str | None:
        return self._unixfrom

    def is_multipart(self) -> bool:
        return False

    def get_payload(self) -> str:
        return self._payload

    def set_payload(self, payload: str) -> None:
        self._payload = payload

    def keys(self) -> list[str]:
        return [field for field, _ in self._headers]

    def values(self) -> list[str]:
        return [value for _, value in self._headers]

    def items(self) -> list[tuple[str, str]]:
        return self._headers[:]

    def get(self, name: str, failobj: str | None = None) -> str | None:
        name = name.lower()
        for field, value in self._headers:
            if field.lower() == name:
                return value
        return failobj

    def __getitem__(self, name: str) -> str | None:
        return self.get(name)

    def __setitem__(self, name: str, value: str) -> None:
        if not _valid_field_name(name):
            raise ValueError("Header field name contains invalid characters: " + repr(name))
        self._headers.append((name, value))

    def get_all(self, name: str, failobj: list[str] | None = None) -> list[str] | None:
        values: list[str] = []
        name = name.lower()
        for field, value in self._headers:
            if field.lower() == name:
                values.append(value)
        if values:
            return values
        return failobj

    def get_content_type(self) -> str:
        value = self.get("content-type")
        if value is None:
            return "text/plain"
        ctype = value.split(";")[0].strip().lower()
        if len(ctype.split("/")) != 2:
            return "text/plain"
        return ctype

    def get_content_maintype(self) -> str:
        return self.get_content_type().split("/")[0]
