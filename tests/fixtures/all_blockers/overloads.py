"""jinja2/environment.py:711: overload stubs of a method whose implementation is refused."""

import typing


def internal(function: typing.Any) -> typing.Any:
    return function


class Environment:
    @typing.overload
    def compile(self, source: str) -> str: ...

    @typing.overload
    def compile(self, source: bytes) -> bytes: ...

    @internal
    def compile(self, source: typing.Any) -> typing.Any:
        return source


print(Environment().compile("x"))
