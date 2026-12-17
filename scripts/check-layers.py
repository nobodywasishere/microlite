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
    {"syntax": "document parser", "types": "type_trace", "target": ""},
    {"macro_values": ""},
    {"index": "requires"},
    {"macros": ""},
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


def imports(text, module_depth=1):
    """Read the first path segment of each qualified use, including inline paths.

    >>> list(imports('use crate::{index::{A, B}, Server as S}; crate::world::View'))
    [('index', 1), ('server', 1), ('world', 1)]
    >>> list(imports('/* /* */ crate::a */ r#"crate::b"#; // crate::c\\nmicrolite::Server'))
    [('server', 2)]
    >>> list(imports('super::private::foo(); super::super::types::Ty;', 2))
    [('types', 1)]
    >>> list(imports('mod tests { use super::types; use super::super::server::Api; }'))
    [('server', 1)]
    >>> list(imports('use super::{config, source}; use super::*;'))
    []
    >>> list(imports('use syntax::{parser, document}; mcp::serve(); use std::fs;', 0))
    [('syntax', 1), ('mcp', 1)]
    """
    stream = list(tokens(text))
    # An inline module adds one parent. A function or use group does not.
    scopes = []
    for i, (root, offset) in enumerate(stream[:-1]):
        if root == "{":
            inline = i >= 2 and stream[i - 2][0] == "mod"
            scopes.append(inline)
            module_depth += inline
        elif root == "}" and scopes:
            module_depth -= scopes.pop()
        if stream[i + 1][0] != "::" or (i and stream[i - 1][0] == "::"):
            continue
        if module_depth == 0 and root in COMPONENT:
            yield root, text.count("\n", 0, offset) + 1
            continue
        start = i + 2
        if root == "super":
            parents = 1
            while start + 1 < len(stream) and stream[start][0] == "super" and stream[start + 1][0] == "::":
                start += 2
                parents += 1
            if parents != module_depth:
                continue
        elif root not in ("crate", "microlite"):
            continue
        # Read direct children of crate::{...}, skipping nested use trees.
        depth = 0
        first = True
        for j in range(start, len(stream)):
            word, offset = stream[j]
            if word == "{":
                depth += 1
            elif word == "}":
                depth -= 1
            elif first:
                target = "server" if word == "Server" else word
                # A parent glob or function can refer to the binary's own
                # items (e.g. super::config), without naming a module.
                if root != "super" or target in COMPONENT:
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
        modules = path.relative_to(root / "src").parts
        source = Path(modules[0]).stem
        depth = len(modules) - int(path.name in {"mod.rs", "lib.rs", "main.rs"})
        for target, line in imports(path.read_text(encoding="utf8"), depth):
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
