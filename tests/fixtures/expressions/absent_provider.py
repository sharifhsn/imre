"""Exception handling on a provider absent from every import root."""

from typing import TYPE_CHECKING, Union

if TYPE_CHECKING:
    import missing_local_widget_173 as optional


def transform(value: int) -> Union[int, "optional.Widget"]:
    try:
        from missing_local_widget_173.provider import build
    except ImportError:
        return value
    else:
        return build(value)


def handle() -> None:
    try:
        import missing_local_widget_173 as provider
    except ModuleNotFoundError as error:
        print(str(error), error.name)
    finally:
        print("finished")


def propagate() -> None:
    try:
        import missing_local_widget_173.util
    except ValueError:
        print("wrong handler")


print(transform(17))
handle()
try:
    propagate()
except ImportError as exc:
    print(str(exc))
