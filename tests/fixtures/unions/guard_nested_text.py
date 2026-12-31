def classify(value: object | None) -> str:
    if value is not None and type(value) is str:
        return value.upper()
    return "other"


print(classify(None), classify("grün"), classify(3))
