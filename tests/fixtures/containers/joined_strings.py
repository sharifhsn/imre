def filtered_words(text: str, keys: set[str], sep: str) -> None:
    print(sep.join([w for w in text.split() if w in keys]))
    print(sep.join([w if w in keys else "" for w in text.strip().split()]))


keys = {"a", "é"}
filtered_words("  x\x1ca\x1dé\x1ex\x1fa\u3000x  ", keys, "🚀")
filtered_words("  x\va\x1c\x1dx\x1ea\x1fa ", keys, "#")
keys.add("x")
filtered_words("é\t x  x\n", keys, "")
filtered_words("  \u00a0 ", keys, ".")
filtered_words("a", keys, "/")
filtered_words(" x ", keys, "/")
filtered_words("missing", keys, "/")
filtered_words("  x é a missing é x\ta a x  é ", keys, " ")
filtered_words("x\té\ta", keys, "\t")
for j in range(1024):
    keys.add(str(j))
filtered_words("1 12 1 12 1\x00 é é", keys, " ")
alias = keys
alias.discard("1")
alias.add("1\x00")
filtered_words("1 12 1 12 1\x00 é é", keys, " ")


def item(events: list[str], text: str) -> str:
    events.append(text)
    if text == "bad":
        raise ValueError("bad row")
    return text


def report(groups: list[list[str]], early: bool, events: list[str]) -> str:
    lines: list[str] = []
    if early:
        return "early"
    for group in groups:
        lines.append("[")
        lines.extend(item(events, text) for text in group)
        lines.extend(["", "]"])
    return " · ".join(lines)


def visible(early: bool) -> str:
    lines: list[str] = []
    saved = lines
    lines.append("")
    if early:
        return "/".join(saved)
    saved.append(str(len(lines)))
    return "/".join(lines)


def self_extend() -> str:
    lines: list[str] = []
    lines.append("own")
    lines.extend(lines)
    return "-".join(lines)


def read_before_join() -> str:
    lines: list[str] = []
    lines.append("a")
    lines.append("/".join(lines))
    return "→".join(lines)


events: list[str] = []
print(report([], False, events))
print(report([["not evaluated"]], True, events))
print(report([["α", ""], ["🚀"], []], False, events))
try:
    print(report([["before", "bad", "after"]], False, events))
except ValueError as error:
    print(str(error))
for event in events:
    print(event)
print(visible(True))
print(visible(False))
print(self_extend())
print(read_before_join())

events.clear()
for number in [-3, 1 << 125]:
    print("→".join([item(events, "α"), str(number), "🚀", "", "z"]))
try:
    print("/".join([item(events, "first"), item(events, "bad"), item(events, "last")]))
except ValueError:
    print(events)


def repeat_quality(text: str, seq: str, seen: list[str]) -> None:
    i = 71
    print("".join([text for i in range(0, len(item(seen, seq)))]), i)
    print("".join([item(seen, text) for i in range(len(seq))]))
    print("".join([text for i in range(-(1 << 100))]))


events.clear()
repeat_quality("ś🚀", "λAB", events)
repeat_quality("bad", "", events)
try:
    repeat_quality("ignored", "bad", events)
except ValueError:
    print(events)


def concatenate(values: tuple[str, ...]) -> str:
    return "".join(x for x in values)


def segment_identity(text: str, empty: str, log: list[str]) -> None:
    print(concatenate((text,)) is text, concatenate((empty, text)) is text)
    print("".join([x for x in [text]]) is text, "".join(map(str, [empty, text])) is text)
    print(item(log, ":").join(x for x in [item(log, text), item(log, "last")]))
    print(":".join(x for x in (text, empty, text) if item(log, x)), log)


segment_identity("word", "", [])
