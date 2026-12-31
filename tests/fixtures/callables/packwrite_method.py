class Renderer:
    def __init__(self, text: str):
        self.text = text

    def render(self, *tokens: str) -> str:
        if not tokens:
            tokens = (self.text,)
        return " ".join(tokens)


task = Renderer("α")
print(task.render(), task.render("β", "γ"))
