import json


def conditional(text: str, read: bool) -> None:
    row = json.loads(text)
    print("loaded")
    if read:
        print(row["k"] == "yes")


def direct(text: str) -> bool:
    return json.loads(text)["é"] != "𝄞"


def shared(text: str) -> None:
    row = json.loads(text)
    print(row["k"] == "yes", row["other"] == "no")


for text in [
    '{"k":"yes"}',
    '{"k":null}',
    '{"k":true}',
    '{"k":{"a":1}}',
    '{"k":"yes","k":"no"}',
    '{"k":"no","k":"yes"}',
    '{"k":"yes","\\u006b":"no"}',
    '{"k":"yes","ignored":[false,{},true]}',
    '{"k":"yes","ignored":[false,]}',
    '{"k":"yes"} trailing',
    '{}',
    '[]',
]:
    for read in [True, False]:
        try:
            conditional(text, read)
        except ValueError:
            print("decode")
        except KeyError:
            print("key")
        except TypeError:
            print("type")

print(direct('{"é":"𝄞"}'), direct('{"é":"x"}'))
shared('{"k":"yes","other":"no"}')
