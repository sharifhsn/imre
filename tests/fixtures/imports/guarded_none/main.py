"""After a guarded fallback, `mod is not None` / `mod is None` on a name that is
statically None, or statically a module, selects its branch for the whole program:
the other branch, which uses the value as only the other outcome allows, is not
compiled. Module level and in functions, with early returns."""

import opt

print(opt.use(), opt.early(), opt.have(), opt.have_early())
