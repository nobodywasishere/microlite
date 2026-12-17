#!/usr/bin/env python3
"""Report Rust module edges until separate crates enforce the dependency graph.

Run with no flags for a report, --enforce syntax types to freeze individual
components, or --strict to reject every violation. Includes cfg(test) code.
"""
import argparse
from collections import defaultdict
from pathlib import Path
import re

# PLAN.md, phase 3. Only imports within a component or down a layer are legal.
# Keep legacy module names here until they move to their target component.
LAYERS = [
    {"syntax": "document parser auto_end ecr ranges", "types": "type_trace"},
    {"index": "requires", "macros": ""},
    {"world": "project occurrences"},
    {"semantics": "analysis parameters"},
    {"ide": "diagnostics"},
    {"server": ""},
    {"hosts": "main mcp native_generators native_inputs native_macros wasm lib"},
]
LEVEL = {name: n for n, layer in enumerate(LAYERS) for name in layer}
COMPONENT = {
    module: name
    for layer in LAYERS
    for name, old in layer.items()
    for module in [name, *old.split()]
}

# Ignore imports in comments, Rust strings (including raw Crystal fixtures)
# and character literals. Leave lifetimes like 'a alone.
TOKEN = re.compile(
    r'//[^\n]*|/\*|(?:b|c)?r(#*)".*?"\1|"(?:[^"\\]|\\.)*"|'
    r"'(?:[^'\\]|\\.)'|(?P<code>(?:r#)?\w+|::|\S)", re.S
)
COMMENT = re.compile(r"/\*|\*/")


def tokens(text):
    end = 0
    while match := TOKEN.search(text, end):
        end = match.end()
        if match[0] == "/*":
            depth = 1
            while depth and (marker := COMMENT.search(text, end)):
                depth += 1 if marker[0] == "/*" else -1
                end = marker.end()
        elif match["code"]:
            yield match[0].removeprefix("r#"), match.start()


def imports(text):
    """Read the first path segment of each qualified use, including inline paths.

    >>> list(imports('use crate::{index::{A, B}, Server as S}; crate::world::View'))
    [('index', 1), ('server', 1), ('world', 1)]
    >>> list(imports('/* /* */ crate::a */ r#"crate::b"#; // crate::c\\nmicrolite::Server'))
    [('server', 2)]
    """
    stream = iter(tokens(text))
    for root, _ in stream:
        if root not in ("crate", "microlite") or next(stream, ("",))[0] != "::":
            continue
        # Read direct children of crate::{...}, skipping nested use trees.
        depth = 0
        first = True
        for word, offset in stream:
            if word == "{":
                depth += 1
            elif word == "}":
                depth -= 1
            elif first:
                target = "server" if word == "Server" else word
                yield target, text.count("\n", 0, offset) + 1
                first = False
            elif word == "," and depth == 1:
                first = True
            if depth == 0:
                break


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--enforce", nargs="+", choices=LEVEL, default=[])
    args.add_argument("--strict", action="store_true")
    args.add_argument("--all", action="store_true", help="show all edges and locations")
    opts = args.parse_args()
    root = Path(__file__).resolve().parents[1]
    edges = defaultdict(list)
    for path in sorted((root / "src").rglob("*.rs")):
        source = Path(path.relative_to(root / "src").parts[0]).stem
        for target, line in imports(path.read_text(encoding="utf8")):
            if source != target:
                edges[source, target].append(f"{path.relative_to(root)}:{line}")

    failed = False
    violations = references = 0
    for (source, target), sites in sorted(edges.items()):
        a, b = COMPONENT.get(source), COMPONENT.get(target)
        allowed = a and b and (a == b or LEVEL[b] < LEVEL[a])
        if not allowed:
            violations += 1
            references += len(sites)
            failed |= opts.strict or a in opts.enforce
        if not allowed or opts.all:
            where = ", ".join(sites) if opts.all else sites[0]
            print(
                f"{'ok' if allowed else '!'} {source} ({a or '?'}) -> {target} ({b or '?'})"
                f"  [{len(sites)}] {where}"
            )
    print(f"{violations} of {len(edges)} module edges violate layering ({references} references)")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
