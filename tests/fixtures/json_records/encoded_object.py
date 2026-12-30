import json


def update(items: list[str]) -> int:
    items.append("two")
    return len(items)


def report() -> None:
    items = ["one"]
    labels = {"name": "α"}
    label = labels["name"]
    limit = 1 << 90
    metadata = {"label": label, "size": int("1"), "limit": limit}
    result = {
        "metadata": metadata,
        "items": items,
        "count": update(items),
        "labels": labels,
        "status": {"valid": True, "error": None},
    }
    print(json.dumps(result))
    labels["name"] = "β"
    print(json.dumps(result, sort_keys=True, ensure_ascii=False))


report()


def replace(data: dict[str, int]) -> str:
    data = {"x": 1}
    return json.dumps(data)


print(replace({"y": 0}))
