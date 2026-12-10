# The typing-base half of typing_bases/abstract_base_classes.py: abstract methods
# and properties, partially abstract subclasses and super() into an abstract body.
from __future__ import annotations

import abc


class Parameter(abc.ABC):
    param_type_name = "parameter"

    def __init__(self, name: str, required: bool = False) -> None:
        self.name = name
        self.required = required

    @abc.abstractmethod
    def get_usage_pieces(self) -> list[str]:
        return [self.name]

    @property
    @abc.abstractmethod
    def human_readable_name(self) -> str: ...

    def get_error_hint(self) -> str:
        return " / ".join(f"'{piece}'" for piece in self.get_usage_pieces())

    def describe(self) -> str:
        return f"{self.param_type_name} {self.human_readable_name}: {self.get_error_hint()}"


class Option(Parameter):
    param_type_name = "option"

    def get_usage_pieces(self) -> list[str]:
        return ["--" + piece for piece in super().get_usage_pieces()]

    @property
    def human_readable_name(self) -> str:
        return self.name


class Argument(Parameter):
    param_type_name = "argument"

    def get_usage_pieces(self) -> list[str]:
        return [self.name.upper() + ("" if self.required else "...")]

    @property
    def human_readable_name(self) -> str:
        return self.name.upper()


class HalfDone(Parameter):
    def get_usage_pieces(self) -> list[str]:
        return []


class Finished(HalfDone):
    @property
    def human_readable_name(self) -> str:
        return "finished"


params: list[Parameter] = [Option("verbose"), Argument("src", required=True), Argument("rest")]
print("describe:", [param.describe() for param in params])
print("super() into abstract body:", Option("x").get_usage_pieces(), Finished("f").describe())
print("class attribute override:", [param.param_type_name for param in params], Parameter.param_type_name)
print("isinstance/issubclass:", isinstance(params[0], Parameter), issubclass(Finished, Parameter), issubclass(Option, Argument))
