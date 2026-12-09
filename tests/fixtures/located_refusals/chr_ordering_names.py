def letters(codes: list[int]) -> list[str]:
    return [chr(code) for code in codes]


NAMES = letters([65, 66])
