def parse(raw: str) -> int:
    try:
        value: int = int(raw)
    except ValueError:
        pass
    return value


def add(delta: int):
    global value
    value += delta


def apply(line: str):
    match line.split():
        case ["add", value]:
            add(parse(value))
            print("Added", value)


def report(line: str):
    try:
        apply(line)
    except UnboundLocalError as value:
        print(line, value)


def commands(text: str):
    return [value for line in text.splitlines() if (value := line.strip())]


value = 100
for command in commands(" add 03\n\nadd three "):
    report(command)
print(value)
