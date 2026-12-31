from __future__ import annotations

TYPE_CHECKING = False
if TYPE_CHECKING:
    from typing import Literal as Tag
    import missing_annotation_only


def label(name: Tag["a", "b"]) -> str:
    return name


print(label("a"), TYPE_CHECKING)
