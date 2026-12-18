#!/usr/bin/env python3
"""Replay pinned Crystal sources through Server::request. Run from the repo root."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tarfile

CORPUS = Path("bench/snapshot")
OUT = Path("target/snapshot")
# Keep project URIs, host flags, file order and source bytes independent of the machine.
PROJECTS = {
    "crystal": ("crystal-lang/crystal", "3462c0774d5353a76c5f95cf51cea597ba7b8f29", None),
    "kemal": ("kemalcr/kemal", "bf249fe507722f0e3866e270ee07065532e27872", "src/kemal.cr"),
    "ameba": ("crystal-ameba/ameba", "7df23dba2fa90663ad22be7b5c66dc7ec52bc5b1", "src/cli.cr"),
    "lucky": ("luckyframework/lucky", "ef466470e3c0ab9d2b3150da42aebffe6cc43873", "src/lucky.cr"),
}
# Lower bounds from the pinned sources without installed shards. Standalone
# control files are checked separately, even for incomplete projects.
MIN_CONTROLS = {"ameba": 187, "kemal": 0, "lucky": 2}
METHODS = ("hover", "definition", "completion", "inlayHint", "diagnostic")


def sources(name, repos):
    repo, rev, _ = PROJECTS[name]
    path = (repos or OUT / "git") / name
    git = ["git", "-C", str(path)]
    if not repos:
        path.mkdir(exist_ok=True, parents=True)
        if not (path / "HEAD").exists():
            subprocess.run([*git, "init", "--quiet", "--bare"], check=True)
        if subprocess.run([*git, "cat-file", "-e", rev], stderr=subprocess.DEVNULL).returncode:
            subprocess.run([*git, "fetch", "--depth=1", "--no-tags",
                            f"https://github.com/{repo}.git", rev], check=True)
    data = subprocess.check_output([*git, "archive", rev, "src"])
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        return {f.name: archive.extractfile(f).read().decode()
                for f in archive if f.isfile() and f.name.endswith(".cr")}


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":"), sort_keys=True)


def requests(name, sdk, files, probes, *, compiler=False):
    root = f"file:///{name}"
    entry = PROJECTS[name][2]
    folders = [] if not entry else [{"uri": root, "microlite": {"entrypoints": [
        {"path": entry, "crystalVersion": "1.22.3"}]}}]
    if compiler:
        folders = [{"uri": root, "microlite": {"stdlibPath": "src", "entrypoints": [
            {"path": "src/compiler/crystal.cr", "flags": ["i_know_what_im_doing"]}]}}]
    yield {"method": "initialize", "params": {"workspaceFolders": folders,
                                             "microliteHost": {"platform": "linux", "arch": "x64"}}}
    yield {"method": "initialized", "params": {}}
    for file, text in sorted(sdk.items()):
        yield {"method": "microlite/stdlib", "params": {"rootUri": "file:///crystal/src",
                                                        "uri": f"file:///crystal/{file}", "text": text}}
    if folders:
        for file, text in sorted(files.items()):
            yield {"method": "microlite/file", "params": {"uri": f"{root}/{file}", "text": text}}
    active = None
    for probe in probes:
        file, line, col = probe["file"], probe["line"], probe["character"]
        uri = f"{root}/{file}"
        if active != uri:
            if active:
                yield {"method": "textDocument/didClose", "params": {"textDocument": {"uri": active}}}
            active = uri
            yield {"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": uri, "version": 1, "languageId": "crystal", "text": files[file]}}}
        text = files[file].split("\n")[line].encode("utf-16-le")
        if col < 0 or not text[2*col:].decode("utf-16-le").startswith(probe["anchor"]):
            raise ValueError(f"stale probe: {probe}")
        if "replace" in probe:
            lines = files[file].split("\n")
            start = len(text[:2*col].decode("utf-16-le"))
            old = lines[line]
            lines[line] = old[:start] + probe["replace"] + old[start + len(probe["anchor"]):]
            text = lines[line].encode("utf-16-le")
            yield {"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": uri, "version": 2},
                "contentChanges": [{"text": "\n".join(lines)}]}}
        for method in METHODS:
            params = {"textDocument": {"uri": uri}}
            if method == "inlayHint":
                params["range"] = {"start": {"line": max(0, line-3), "character": 0},
                                   "end": {"line": line, "character": len(text)//2}}
            elif method != "diagnostic":
                params["position"] = {"line": line, "character": col}
            yield {"jsonrpc": "2.0", "id": 1, "method": f"textDocument/{method}", "params": params}
        if "replace" in probe:
            yield {"method": "textDocument/didClose", "params": {"textDocument": {"uri": uri}}}
            active = None


def diagnose_all(name, sdk, files):
    # Start a fresh process so the sweep cannot change the pinned replies or traces.
    messages = list(requests(name, sdk, files, []))
    paths = sorted(files) if PROJECTS[name][2] else []
    script = {"uri": f"file:///{name}/standalone.cr"}
    messages.append({"method": "textDocument/didOpen", "params": {"textDocument": {
        **script, "version": 1, "languageId": "crystal", "text": "foo : Int32 = 1\nfoo.meow"}}})
    messages.append({"id": 1, "method": "textDocument/diagnostic", "params": {"textDocument": script}})
    messages.append({"method": "textDocument/didClose", "params": {"textDocument": script}})
    probe = '"probe".microlite_missing_method\n'
    for path in paths:
        doc = {"uri": f"file:///{name}/{path}"}
        report = {"id": 1, "method": "textDocument/diagnostic", "params": {"textDocument": doc}}
        messages.append({"method": "textDocument/didOpen", "params": {"textDocument": {
            **doc, "version": 1, "languageId": "crystal", "text": files[path]}}})
        messages.append(report)
        # Put the control before long bodies that may exhaust the call budget.
        messages.append({"method": "textDocument/didChange", "params": {
            "textDocument": {**doc, "version": 2}, "contentChanges": [{"text": probe + files[path]}]}})
        messages.append(report)
        messages.append({"method": "textDocument/didClose", "params": {"textDocument": doc}})

    data = "".join(encode(m) + "\n" for m in messages)
    output = subprocess.check_output(["cargo", "run", "--release", "--locked", "--quiet",
                                      "--example", "snapshot"], input=data.encode())
    replies = iter(json.loads(line)["result"]["items"] for line in output.splitlines())
    control = next(replies)
    if [d["message"] for d in control] != ["Undefined method 'meow' for Int32"]:
        raise ValueError(f"{name}: failed standalone control {control}")
    if not paths:
        return
    silent = []
    for path in paths:
        if errors := next(replies):
            raise ValueError(f"{name}/{path}: unexpected diagnostics {errors}")
        if not any(d["code"] == "undefined-method" and d["range"]["start"]["line"] == 0
                   for d in next(replies)):
            silent.append(path)
    if next(replies, None) is not None:
        raise ValueError(f"{name}: unexpected extra diagnostic reply")
    (OUT / f"{name}-silent.json").write_text(json.dumps(silent, indent=2) + "\n")
    detected = len(paths) - len(silent)
    print(f"{name}: no unexpected diagnostics, {detected}/{len(paths)} missing-method controls detected",
          flush=True)
    if detected < MIN_CONTROLS[name]:
        raise ValueError(f"{name}: expected at least {MIN_CONTROLS[name]} missing-method controls")


def check_definitions(sdk):
    # Exact compiler targets are independent of the updatable response hashes.
    cases = []
    for row in (CORPUS / "definitions.txt").read_text().splitlines():
        site, name, target, _ = row.split()
        file, line, column = site.split(":")
        probe = dict(file=file, line=int(line)-1, character=int(column)-1, anchor=name)
        cases.append((probe, target))
    if len(cases) != 19 or len({(p["file"], p["line"], p["character"]) for p, _ in cases}) != 19:
        raise ValueError("expected 19 distinct compiler calls")
    messages = requests("crystal", sdk, sdk, [p for p, _ in cases], compiler=True)
    data = "".join(encode(m) + "\n" for m in messages
                   if "id" not in m or m["method"] == "textDocument/definition")
    output = subprocess.check_output(["cargo", "run", "--release", "--locked", "--quiet",
                                      "--example", "snapshot"], input=data.encode())
    errors = []
    for (probe, expected), line in zip(cases, output.splitlines(), strict=True):
        locations = json.loads(line)["result"]
        actual = [loc["uri"].removeprefix("file:///crystal/") + ":" +
                  str(loc["range"]["start"]["line"] + 1) for loc in locations]
        if actual != [expected]:
            errors.append(f"{probe}: expected {expected}, got {actual}")
    if errors:
        raise ValueError("\n".join(errors))
    print(f"Crystal: verified {len(cases)} exact definition targets", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repos", type=Path, help="parent of four local git clones, for offline use")
    parser.add_argument("--update", action="store_true", help="replace reviewed baseline hashes")
    parser.add_argument("--trace-types", action="store_true", help="also record inferred type spellings and limit hits")
    parser.add_argument("--diagnose-all", action="store_true", help="check each application source and probe missing methods")
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    probes = [json.loads(line) for line in (CORPUS / "positions.jsonl").read_text().splitlines()]
    if {q["project"] for q in probes} != PROJECTS.keys() or len({
            (q["project"], q["file"], q["line"], q["character"], q.get("replace")) for q in probes}) != len(probes):
        raise ValueError("missing project or duplicate position")
    sdk = sources("crystal", args.repos)
    check_definitions(sdk)
    types, hashes, limits = set(), [], {}
    with (OUT / "responses.jsonl").open("w") as log:
        for name in PROJECTS:
            files = sdk if name == "crystal" else sources(name, args.repos)
            if args.diagnose_all:
                diagnose_all(name, sdk, files)
            group = [q for q in probes if q["project"] == name]
            messages = requests(name, sdk, files, group)
            data = "".join(encode(m) + "\n" for m in messages)
            cmd = ["cargo", "run", "--locked", "--quiet", "--example", "snapshot"]
            if args.trace_types:
                trace = OUT / f"{name}-types.json"
                cmd += ["--features", "trace-types", "--", str(trace)]
            output = subprocess.check_output(cmd, input=data.encode())
            replies = iter(map(json.loads, output.splitlines()))
            for q in group:
                digests = {}
                for method in METHODS:
                    reply = next(replies)
                    if "result" not in reply:
                        raise ValueError(f"{q} {method}: {reply}")
                    if method == "diagnostic" and "codes" in q:
                        codes = [d["code"] for d in reply["result"]["items"]]
                        if codes != q["codes"]:
                            raise ValueError(f"{q}: expected diagnostic codes {q['codes']}, got {codes}")
                    print(encode([q, method, reply]), file=log)
                    digests[method] = hashlib.sha256(encode(reply).encode()).hexdigest()
                hashes.append(encode({**q, **digests}))
            if next(replies, None) is not None:
                raise ValueError(f"{name}: unexpected extra reply")
            if args.trace_types:
                types.update(json.loads(trace.read_text()))
                limits[name] = json.loads(trace.with_suffix(".limits.json").read_text())
            print(f"{name}: {len(files)} files, {len(group)} positions", flush=True)
    if args.trace_types:
        (OUT / "types.jsonl").write_text("".join(encode(t) + "\n" for t in sorted(types)))
        print(f"{len(types)} type spellings")
        (OUT / "limits.json").write_text(json.dumps(limits, indent=2, sort_keys=True) + "\n")
        print(f"{sum(sum(row.values()) for row in limits.values())} limit hits")
    actual = "\n".join(hashes) + "\n"
    (OUT / "hashes.jsonl").write_text(actual)
    baseline = CORPUS / "hashes.jsonl"
    if args.update:
        baseline.write_text(actual)
    elif baseline.read_text() != actual:
        raise SystemExit(f"Responses changed. Run diff -u {baseline} {OUT}/hashes.jsonl")
    print(f"Checked {len(hashes) * len(METHODS)} responses")


if __name__ == "__main__":
    main()
