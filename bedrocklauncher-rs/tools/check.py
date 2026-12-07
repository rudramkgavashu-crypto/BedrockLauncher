#!/usr/bin/env python3
"""Static consistency checks for the crate, usable without a Rust toolchain.

`cargo test` is the real gate; this script catches the mistakes that are easy to make when the
crate is edited without a compiler at hand:

* unbalanced braces/parentheses/brackets (ignoring strings, chars, comments and raw strings),
* `mod` declarations without a matching file,
* `crate::a::b::Name` paths whose last segment is not defined anywhere in the crate.

Exit code 0 means no problems were found.
"""

import os
import re
import sys

SRC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src")


def rust_files():
    for root, _dirs, files in os.walk(SRC):
        for name in sorted(files):
            if name.endswith(".rs"):
                yield os.path.join(root, name)


def read(path):
    with open(path, encoding="utf-8") as handle:
        return handle.read()


def strip_literals(source):
    """Removes comments and literal contents so brackets can be counted safely."""
    out = []
    index = 0
    length = len(source)
    state = "code"
    while index < length:
        char = source[index]
        if state == "code":
            if source.startswith("//", index):
                state = "line"
                index += 2
                continue
            if source.startswith("/*", index):
                depth = 1
                index += 2
                while index < length and depth:
                    if source.startswith("/*", index):
                        depth += 1
                        index += 2
                    elif source.startswith("*/", index):
                        depth -= 1
                        index += 2
                    else:
                        index += 1
                state = "code"
                continue
            if char == "r":
                match = re.match(r'r(#+)?"', source[index:])
                if match:
                    hashes = match.group(1) or ""
                    closing = '"' + hashes
                    end = source.find(closing, index + match.end())
                    index = length if end < 0 else end + len(closing)
                    continue
            if char == '"':
                state = "string"
                index += 1
                continue
            if char == "'":
                match = re.match(r"'(?:\\.|[^\\'])'", source[index:])
                index += match.end() if match else 1
                continue
            out.append(char)
            index += 1
        elif state == "string":
            if char == "\\":
                index += 2
                continue
            if char == '"':
                state = "code"
            index += 1
        elif state == "line":
            if char == "\n":
                state = "code"
                out.append("\n")
            index += 1
        else:  # block comment
            index += 1
    return "".join(out)


def check_balance(path, source):
    code = strip_literals(source)
    pairs = {"{": "}", "(": ")", "[": "]"}
    stack = []
    for char in code:
        if char in pairs:
            stack.append(char)
        elif char in pairs.values():
            if not stack or pairs[stack.pop()] != char:
                return f"{path}: unbalanced '{char}'"
    if stack:
        return f"{path}: unclosed {stack[-1]!r}"
    return None


def main():
    problems = []
    files = list(rust_files())
    if not files:
        print("no Rust sources found", file=sys.stderr)
        return 2

    sources = {path: read(path) for path in files}

    for path, source in sources.items():
        problem = check_balance(path, source)
        if problem:
            problems.append(problem)

    # Module declarations must resolve to a file or folder.
    for path, source in sources.items():
        base = os.path.dirname(path)
        for name in re.findall(r"^\s*(?:pub )?mod ([a-z_][a-z0-9_]*);", source, re.M):
            candidates = [os.path.join(base, name + ".rs"), os.path.join(base, name, "mod.rs")]
            if not any(os.path.exists(candidate) for candidate in candidates):
                problems.append(f"{path}: module '{name}' has no file")

    # Every name defined anywhere in the crate: items, modules and enum variants.
    defined = set()
    for source in sources.values():
        defined.update(re.findall(r"\bfn\s+([a-z_][a-z0-9_]*)", source))
        defined.update(re.findall(r"\b(?:struct|enum|trait|type|mod)\s+([A-Za-z_][A-Za-z0-9_]*)", source))
        defined.update(re.findall(r"\b(?:const|static)\s+([A-Z_][A-Z0-9_]*)", source))
        for body in re.findall(r"\benum\s+[A-Za-z0-9_]+\s*\{(.*?)\n\}", source, re.S):
            defined.update(re.findall(r"(?:^|\n)\s*([A-Z][A-Za-z0-9_]*)", body))

    # `crate::` paths may end in an associated item (`Version::new`), which is not a free item.
    associated = {"new", "parse", "now", "from", "default", "defaults", "load", "save"}
    for path, source in sources.items():
        for match in re.finditer(r"crate::(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Za-z_][A-Za-z0-9_]*)", source):
            tail = match.group(1)
            if tail not in defined and tail not in associated:
                problems.append(f"{path}: crate:: path ends in unknown '{tail}'")

    if problems:
        for problem in problems:
            print(problem)
        return 1

    print(f"checked {len(files)} files: no problems found")
    return 0


if __name__ == "__main__":
    sys.exit(main())
