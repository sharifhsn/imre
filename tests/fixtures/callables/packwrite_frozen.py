def read(*items: str) -> None:
    def keep() -> int:
        return len(items)
    print(keep())
    items = ("new",)
    print(keep())


read()
read("p","r")
