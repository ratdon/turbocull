"""Licence/provenance gates for the private packagers. Standard library only."""

import argparse
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path


PERMISSIVE = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause",
    "BSD-3-Clause", "BSL-1.0", "CC0-1.0", "ISC", "MIT", "MIT-0", "Unlicense",
    "Unicode-3.0", "Unicode-DFS-2016", "Zlib", "IJG", "OFL-1.1",
    "Ubuntu-font-1.0", "libpng-2.0",
}
LGPL = {"LGPL-2.1-only", "LGPL-2.1-or-later", "LGPL-3.0-only", "LGPL-3.0-or-later"}
MEDIA = {".arw", ".jpg", ".jpeg", ".xmp", ".hif", ".heic", ".heif", ".db", ".sqlite"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def allowed_expression(expression, allowed):
    """Evaluate SPDX AND/OR without accepting an incompatible OR branch."""
    tokens = re.findall(r"\(|\)|[^\s()]+", expression)
    position = 0

    def atom():
        nonlocal position
        require(position < len(tokens), "Incomplete licence expression")
        token = tokens[position]
        position += 1
        if token == "(":
            result = either()
            require(position < len(tokens) and tokens[position] == ")", "Unclosed licence")
            position += 1
            return result
        require(token not in {"AND", "OR", "WITH", ")"}, "Invalid licence expression")
        if position < len(tokens) and tokens[position] == "WITH":
            position += 1
            require(position < len(tokens), "Missing licence exception")
            token += " WITH " + tokens[position]
            position += 1
        return token in allowed

    def both():
        nonlocal position
        result = atom()
        while position < len(tokens) and tokens[position] == "AND":
            position += 1
            right = atom()
            result = result and right
        return result

    def either():
        nonlocal position
        result = both()
        while position < len(tokens) and tokens[position] == "OR":
            position += 1
            right = both()
            result = result or right
        return result

    result = either()
    require(position == len(tokens), "Invalid licence expression")
    return result


def checked_file(value, base):
    path = Path(value)
    if not path.is_absolute():
        path = base / path
    path = path.resolve(strict=True)
    require(path.is_file() and path.suffix.lower() not in MEDIA, f"Unsafe input: {path}")
    return path


def read_manifest(path):
    data = json.loads(path.read_text())
    require(data.get("schema") == 1, "Native manifest must use schema 1")
    records = {}
    for item in data["libraries"]:
        library = checked_file(item["path"], path.parent)
        require(re.fullmatch(r"[A-Za-z0-9_.+-]+", library.name),
                f"Unsafe library filename: {library.name}")
        require(library not in records, f"Duplicate native record: {library}")
        require(item.get("reviewed") is True, f"Licence/build review required: {library}")
        require(item.get("version"), f"Missing native version: {library}")
        require(item["source_url"].startswith("https://"), f"Missing source URL: {library}")
        require(allowed_expression(item["license"], PERMISSIVE | LGPL),
                f"Unapproved native licence: {library}: {item['license']}")
        require(item.get("notices"), f"Missing licence/copyright texts: {library}")
        notices = [checked_file(name, path.parent) for name in item["notices"]]
        # Require a complete, local source kit for any LGPL expression, even an OR.
        source = None
        if "LGPL-" in item["license"]:
            source = checked_file(item["source_archive"], path.parent)
            require(source.name.endswith((".tar.gz", ".tar.xz", ".tar.bz2", ".zip")),
                    f"Expected corresponding source archive: {source}")
            require(item.get("build_instructions", "").strip(),
                    f"Missing LGPL build/replace instructions: {library}")
        require(item.get("role", "library") in {"library", "heif", "plugin"},
                f"Unknown native role: {library}")
        records[library] = dict(item, notices=notices, source=source)
    require(sum(item.get("role") == "heif" for item in records.values()) == 1,
            "Manifest must name exactly one libheif (role: heif)")
    heif = next(path for path, item in records.items() if item.get("role") == "heif")
    require(heif.name.startswith("libheif."), "The heif role must name libheif")
    return records


def native_notices(records, stage):
    folder = stage / "LICENSES"
    folder.mkdir(exist_ok=True)
    sources = stage / "SOURCES"
    sources.mkdir()
    lines = ["Native libraries (reviewed records supplied by the package builder)."]
    for index, (path, item) in enumerate(sorted(records.items())):
        require(not re.search(r"x26[45]", path.name, re.I), f"GPL encoder refused: {path}")
        lines.extend(["", f"{path.name} {item['version']}: {item['license']}",
                      item["source_url"]])
        library = re.sub(r"(?:\.[0-9][0-9.]*)?\.dylib$|\.so(?:\.[0-9.]*)?$", "", path.name)
        version = re.sub(r"[^A-Za-z0-9_.+-]", "_", str(item["version"]))
        for notice in item["notices"]:
            text = notice.read_text(encoding="utf-8")
            stem = f"{library}-{version}"
            if len(item["notices"]) > 1:
                stem += "-" + re.sub(r"[^A-Za-z0-9_.+-]", "_", notice.name)
            name = stem + ".txt"
            suffix = 2
            while (folder / name).exists():
                name = f"{stem}-{suffix}.txt"
                suffix += 1
            (folder / name).write_text(text, encoding="utf-8")
            lines.append(f"Licence/copyright text: LICENSES/{name}")
        if item["source"]:
            name = f"{index}-{item['source'].name}"
            shutil.copyfile(item["source"], sources / name)
            lines.extend([f"Corresponding source: SOURCES/{name}", item["build_instructions"]])
    lines.extend(["", "LGPL libraries remain dynamically loaded and replaceable.",
                  "No checksum enforcement or hardened runtime restricts replacement.",
                  "On macOS, ad-hoc sign a replacement: codesign --force --sign - lib/<name>"])
    return "\n".join(lines)


def cargo_about_notices(data, stage):
    require(data["licenses"], "cargo-about produced no licence texts")
    lines = ["cargo-about licence selections. Review fallback texts, source headers,",
             "bundled assets and all notices before distribution.",
             "See also THIRD-PARTY-NOTICES.txt."]
    for licence in data["licenses"]:
        require(licence["text"] and licence["used_by"], "Incomplete cargo-about licence")
        lines.extend(["", licence["id"]])
        lines.extend(f"{item['crate']['name']} {item['crate']['version']}"
                     for item in licence["used_by"])
        if licence["source_path"] is None:
            lines.append("Fallback licence text; copyright/notice review required.")
        elif licence["id"] == "MIT" and re.search(
                r"<copyright holders?>|\[copyright holders?\]", licence["text"], re.I):
            lines.append("Placeholder copyright; notice review required.")
        lines.append(licence["text"])
    (stage / "CARGO-ABOUT-NOTICES.txt").write_text("\n".join(lines), encoding="utf-8")


def default_crate_notices():
    path = Path(__file__).resolve().parent / "crate-notices" / "crate-notices.json"
    entries = json.loads(path.read_text(encoding="utf-8"))
    for entry in entries.values():
        if "notices" in entry:
            entry["notices"] = [str(path.parent / name) for name in entry["notices"]]
    return entries


def crate_notices(metadata, stage, overrides=None, base=None):
    packages = {item["id"]: item for item in metadata["packages"]}
    nodes = {item["id"]: item for item in metadata["resolve"]["nodes"]}
    roots = [item["id"] for item in packages.values() if item["name"] == "turbocull_egui"]
    require(len(roots) == 1, "Cannot identify desktop crate in Cargo metadata")
    seen = set()
    queue = roots[:]
    while queue:
        key = queue.pop()
        if key in seen:
            continue
        seen.add(key)
        for dep in nodes[key]["deps"]:
            if not any(edge["kind"] is None for edge in dep["dep_kinds"]):
                continue
            if any("proc-macro" in target["kind"] for target in packages[dep["pkg"]]["targets"]):
                continue
            queue.append(dep["pkg"])
    lines = ["Rust runtime crates. Compatible OR alternatives are selected under",
             "the permissive licences listed here; no GPL/AGPL alternative is selected."]
    for item in sorted((packages[key] for key in seen), key=lambda item: item["name"]):
        if not item["source"]:
            continue
        expression = item.get("license") or ""
        # Cargo used "/" for licence alternatives before SPDX "OR".
        policy_expression = expression
        if re.fullmatch(r"[\w.+-]+(?:\s*/\s*[\w.+-]+)+", expression):
            policy_expression = re.sub(r"\s*/\s*", " OR ", expression)
        require(allowed_expression(policy_expression, PERMISSIVE),
                f"Review Rust licence: {item['name']} {expression}")
        lines.extend(["", f"{item['name']} {item['version']}: {expression}",
                      item.get("repository") or ""])
        directory = Path(item["manifest_path"]).parent
        files = {file for file in directory.rglob("*") if file.is_file()
                 and file.suffix.lower() not in {".rs", ".c", ".h", ".cc", ".cpp", ".hpp",
                                                  ".py", ".js"}
                 and re.match(r"^(licen[cs]e|copying|copyright|notice|unlicense)", file.name, re.I)}
        if item.get("license_file"):
            files.add(directory / item["license_file"])
        if overrides and f"{item['name']}@{item['version']}" in overrides:
            entry = overrides[f"{item['name']}@{item['version']}"]
            require(entry.get("reviewed") is True, f"Review crate notices: {item['name']}")
            require(entry["source_url"].startswith("https://"), "Missing crate notice source")
            unresolved = entry.get("unresolved", "")
            require(isinstance(unresolved, str), f"Invalid crate notice status: {item['name']}")
            require(entry.get("notices") or unresolved.strip(),
                    f"Missing crate notice texts: {item['name']}")
            files.update(checked_file(name, base) for name in entry.get("notices", []))
            lines.append(entry["source_url"])
            if unresolved.strip():
                lines.append(f"Unresolved attribution: {unresolved.strip()}")
        if not files:
            lines.append("No licence text found; only the declared licence is listed above.")
        if item["name"] == "epaint_default_fonts":
            for name in ("Hack-Regular.txt", "OFL.txt", "UFL.txt",
                         "emoji-icon-font-mit-license.txt"):
                font_notice = directory / "fonts" / name
                if font_notice.is_file():
                    files.add(font_notice)
                else:
                    lines.append(f"Missing bundled font notice: fonts/{name}")
        for file in sorted(files):
            require(file.suffix.lower() not in MEDIA, f"Media in licence input: {file}")
            lines.extend([file.name, file.read_text(encoding="utf-8")])
    (stage / "THIRD-PARTY-NOTICES.txt").write_text("\n".join(lines), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Write Rust licence reports for a package.")
    parser.add_argument("--target", required=True)
    parser.add_argument("--stage", type=Path, required=True)
    args = parser.parse_args()
    scripts = Path(__file__).resolve().parent
    root = scripts.parent
    version = subprocess.check_output(["cargo-about", "--version"], encoding="utf-8")
    require(version.strip() == "cargo-about 0.9.3", "Packaging requires cargo-about 0.9.3")
    # cargo-about filters targets only after resolving workspace metadata.
    subprocess.run(["cargo", "fetch", "--locked"], cwd=root, check=True)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--frozen",
         "--filter-platform", args.target], cwd=root))
    with tempfile.TemporaryDirectory() as temporary:
        output = Path(temporary) / "about.json"
        subprocess.run(["cargo-about", "about", "generate", "--frozen", "--fail",
                        "--target", args.target, "--manifest-path",
                        str(root / "crates" / "turbocull_egui" / "Cargo.toml"),
                        "--config", str(scripts / "cargo-about.toml"), "--format", "json",
                        "--output-file", str(output)], cwd=root, check=True)
        cargo_about_notices(json.loads(output.read_text(encoding="utf-8")), args.stage)
    crate_notices(metadata, args.stage, default_crate_notices())
