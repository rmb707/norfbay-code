#!/usr/bin/env python3
"""Writes the licences of the open source code that is inside a release, as those licences ask for.

  scripts/third-party-licenses.py <file to write> [Rust target, else that of the Mac app]

Run it after the packages in apps/web are installed.
"""
import json, re, subprocess, sys
from collections import defaultdict
from pathlib import Path

out = sys.argv[1]
target = sys.argv[2] if len(sys.argv) > 2 else "aarch64-apple-darwin"
root = Path(__file__).resolve().parent.parent
found = {}  # (name, version) -> (licence name, texts)
# Lists and drawings that were copied into the source. Each has its licence in a file of its own.
COPIED = [
    ("LobeHub Icons", "MIT", "apps/web/src/components/LICENSE-lobe-icons"),
    ("models.dev price list", "MIT", "crates/nb-core/assets/LICENSE-models.dev"),
    ("Agent Client Protocol registry", "Apache-2.0", "crates/nb-core/assets/LICENSE-acp-registry"),
    # Inside the speech library that sherpa-onnx links into nbd.
    ("ONNX Runtime", "MIT", "crates/nb-daemon/speech-licenses/LICENSE-onnxruntime"),
    ("kaldi-native-fbank", "Apache-2.0", "crates/nb-daemon/speech-licenses/LICENSE-kaldi-native-fbank"),
    ("kaldi-decoder", "Apache-2.0", "crates/nb-daemon/speech-licenses/LICENSE-kaldi-decoder"),
    ("kaldifst", "Apache-2.0", "crates/nb-daemon/speech-licenses/LICENSE-kaldifst"),
    ("OpenFst", "Apache-2.0", "crates/nb-daemon/speech-licenses/LICENSE-openfst"),
    ("simple-sentencepiece", "Apache-2.0", "crates/nb-daemon/speech-licenses/LICENSE-simple-sentencepiece"),
    ("KISS FFT", "BSD-3-Clause", "crates/nb-daemon/speech-licenses/LICENSE-kissfft"),
    ("utf8proc", "MIT", "crates/nb-daemon/speech-licenses/LICENSE-utf8proc"),
]
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def add(name, version, licence, folder, authors):
    files = sorted(f for f in folder.iterdir() if f.is_file() and re.match(r"(un)?licen[sc]e|copying|notice", f.name, re.I))
    texts = [f.read_text("utf-8", "replace").strip() for f in files]
    if not texts:
        # Some packages only name their licence. The other ones, such as Apache-2.0, are here with the packages that bring them.
        by = f"This package comes without a licence file. Its authors: {', '.join(authors) or 'the authors of ' + name}. Its licence: {licence}."
        texts = [f"{by}\n\n{MIT}" if re.search(r"\bMIT\b", licence) else by]
    found[name, version] = (licence, texts)


for manifest in ("Cargo.toml", "apps/web/src-tauri/Cargo.toml"):
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target, "--manifest-path", root / manifest]
    data = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    packages = {p["id"]: p for p in data["packages"]}
    needs = {n["id"]: [d["pkg"] for d in n["deps"] if any(k["kind"] is None for k in d["dep_kinds"])] for n in data["resolve"]["nodes"]}
    left, seen = list(data["workspace_members"]), set()
    while left:
        package = left.pop()
        if package not in seen:
            seen.add(package)
            left += needs[package]
    for p in (packages[i] for i in seen):
        if p["source"] or root / "third_party" in Path(p["manifest_path"]).parents:
            add(p["name"], p["version"], p["license"] or "see below", Path(p["manifest_path"]).parent, p["authors"])

web = root / "apps/web"
left, seen = list(json.loads((web / "package.json").read_text("utf-8"))["dependencies"]) + ["tailwindcss"], set()
while left:
    name = left.pop()
    if name not in seen:
        seen.add(name)
        p = json.loads((web / "node_modules" / name / "package.json").read_text("utf-8"))
        left += p.get("dependencies", {})
        add(name, p["version"], p.get("license", "see below"), web / "node_modules" / name, [author] if isinstance(author := p.get("author"), str) else [author["name"]] if author else [])

for name, licence, file in COPIED:
    found[name, "(copied)"] = (licence, [(root / file).read_text("utf-8").strip()])

users = defaultdict(list)
for (name, version), (_, texts) in sorted(found.items()):
    for text in texts:
        users[text].append(f"{name} {version}")
with open(out, "w", encoding="utf-8") as f:
    f.write("NB Code contains this open source code. The source of every package is on crates.io, npmjs.com or, for nearai-hardware, github.com/nearai/inference-sdk.\n\n")
    f.writelines(f"{name} {version}: {licence}\n" for (name, version), (licence, _) in sorted(found.items()))
    for text, names in users.items():
        f.write(f"\n{'=' * 80}\n{', '.join(names)}\n{'-' * 80}\n{text}\n")
print(f"{out}: {len(found)} packages, {len(users)} licence texts")
