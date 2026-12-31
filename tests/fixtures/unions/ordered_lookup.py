import state_ids as palette


def effect() -> str:
    print("default")
    return "fallback"


for action in ("PLAY", "PAUSE"):
    print(getattr(palette, action, effect()))
    print(getattr(palette, action, (action := "MESSAGE")), action)
