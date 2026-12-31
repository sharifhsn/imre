class Gift:
    __match_args__ = ("description", "urgency")
    urgency: int
    description: str

    def __init__(instance, n: int, text: str):
        instance.urgency = n
        instance.description = text


def visit(item: Gift):
    match item:
        case Gift("skip", _):
            print("skipped")
        case Gift(title, rank) if rank > 2:
            print(title, rank)
        case Gift(tag, urgency=n):
            print(n, tag)
        case _:
            print("missing")


visit(Gift(1, "skip"))
visit(Gift(6, "🧭"))
visit(Gift(1, "low"))
