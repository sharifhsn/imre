"""
General functions for HTML manipulation.
"""

# Adapted from CPython 3.14.5 Lib/html/__init__.py (PSF-2.0).


def escape(s: str, quote: bool = True) -> str:
    """
    Replace special characters "&", "<" and ">" to HTML-safe sequences.
    If the optional flag quote is true (the default), the quotation mark
    characters, both double quote (") and single quote (') characters are also
    translated.
    """
    # Escape & first to preserve the entities introduced below.
    s = s.replace("&", "&amp;")
    s = s.replace("<", "&lt;")
    s = s.replace(">", "&gt;")
    if quote:
        s = s.replace('"', "&quot;")
        s = s.replace("'", "&#x27;")
    return s
