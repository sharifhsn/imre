class Page:
    def __init__(self, name: str, caption: str = "untitled"):
        self.title = name + ":" + caption


def render(target: type[Page] | None, args: dict[str, str]) -> Page:
    if target is None:
        target = Page

    def build(key: str) -> Page:
        return target(name=key, **args)

    return build("doc")


print(render(None, {"caption": "one"}).title)
