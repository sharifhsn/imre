class Decode:
    queue: list[tuple[int, str]]
    key: int

    def __init__(agent, samples: list[tuple[int, str]]):
        agent.queue = samples
        agent.key, agent.msg = samples[0]


try:
    state = Decode([(5, "東京"), (7, "β")])
    print(state.key, state.msg, len(state.queue))
except (NameError, TypeError, ValueError, IndexError, AttributeError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
