"""Use synthetic input through Click's original local import."""

import sys
import warnings

from click.termui import hidden_prompt_func

warnings.simplefilter("ignore", UserWarning)
try:
    reply = hidden_prompt_func(sys.argv[1])
    print("received", len(reply), reply == "a雪b")
except EOFError as error:
    print("eof", str(error))
