import uuid


def convert(value: uuid.UUID | str) -> uuid.UUID:
    if isinstance(value, uuid.UUID):
        return value
    value = value.strip()
    return uuid.UUID(value)


original = uuid.UUID("ef000000-0000-4000-8000-000000000042")
print(convert(original) is original)
print(convert("  EF000000-0000-4000-8000-000000000042   "))
try:
    convert("broken")
except ValueError as error:
    print(str(error))
