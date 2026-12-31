import re


def sample(label: str) -> str:
    print(label)
    if label == "fail":
        raise ValueError("stop")
    return "."


def run(left: str, right: str) -> None:
    try:
        print(re.subn(re.escape(sample(left)), "-", sample(right)))
    except ValueError as error:
        print(str(error))


run("value", "text")
run("fail", "text")
run("value", "fail")
