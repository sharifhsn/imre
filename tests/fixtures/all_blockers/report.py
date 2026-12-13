"""A module that compiles: nothing here is refused."""

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    # Only a type checker sees this; it is not one of the module's definitions.
    def typed(values: list[int]) -> str: ...


def render(values: list[int]) -> str:
    return ", ".join([str(value) for value in values])
