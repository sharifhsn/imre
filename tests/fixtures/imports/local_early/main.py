"""A module imported at the top and in a function starts at whichever runs first."""

import early
import late

print("main: start")
print(early.SEEN, late.NAME)
