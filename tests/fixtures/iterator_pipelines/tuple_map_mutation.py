def exercise(items: list[str]) -> None:
    def upper(item: str) -> str:
        if item == "start":
            items.append("after")
        print(item, len(items))
        return item.upper()

    print(tuple(map(upper, items)))
    print(items)


exercise(["start", "猫", "third"])
exercise([])
