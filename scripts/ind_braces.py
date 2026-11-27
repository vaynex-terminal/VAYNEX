"""Convert indentation-style blocks (if / else / for / while) in .ind sources to braces.

Lets indicator logic be written Pine-style and checked by `flowsurface-indicator test`.
Usage: python scripts/ind_braces.py file.ind [...]   (rewrites in place; idempotent)
"""
import re
import sys

OPENERS = re.compile(r"^(if |else if |else$|else\b|for |while )")


def convert(text: str) -> str:
    lines = text.splitlines()
    out = []
    stack = []  # indentation of open blocks

    def close_to(indent):
        while stack and stack[-1] >= indent:
            out.append(" " * stack.pop() + "}")

    for i, raw in enumerate(lines):
        stripped = raw.strip()
        if not stripped:
            out.append(raw)
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        is_else = stripped.startswith("else")
        if is_else:
            # attach to the closing brace of the matching if
            while stack and stack[-1] > indent:
                out.append(" " * stack.pop() + "}")
            if stack and stack[-1] == indent:
                stack.pop()
                out.append(" " * indent + "} " + stripped + " {")
                stack.append(indent)
                continue
        else:
            close_to(indent)
        if OPENERS.match(stripped) and not stripped.endswith("{") and not stripped.endswith("}"):
            out.append(raw + " {")
            stack.append(indent)
        else:
            out.append(raw)
    close_to(0)
    return "\n".join(out) + "\n"


if __name__ == "__main__":
    for path in sys.argv[1:]:
        src = open(path, encoding="utf-8").read()
        open(path, "w", encoding="utf-8", newline="\n").write(convert(src))
        print("converted", path)
