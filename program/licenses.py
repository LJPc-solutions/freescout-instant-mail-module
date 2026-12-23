"""Writes THIRD-PARTY.md: the license texts of everything that is compiled into bin/."""
import json, pathlib, subprocess
here = pathlib.Path(__file__).parent
def cargo(*a): return subprocess.run(["cargo", *a], cwd=here, check=True, capture_output=True, text=True).stdout
used = set()
for target in ("x86_64", "aarch64"):
    tree = cargo("tree", "--locked", "-p", "instant-mail", "-e", "normal", "--prefix", "none", "-f", "{p}", "--target", f"{target}-unknown-linux-musl")
    used |= {tuple(line.split()[:2]) for line in tree.splitlines() if line}
packages = {(p["name"], "v" + p["version"]): p for p in json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]}
texts, missing = {}, []
for key in sorted(used):
    p = packages[key]
    if p["source"] is None: continue
    folder = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")))
    if not files: missing.append(f"{p['name']} {p['version']} ({p['license']}, {p['repository']})")
    for f in files: texts.setdefault(f.read_text(errors="replace").strip(), []).append(f"{p['name']} {p['version']} ({p['license']})")
out = ["# Third-party software", "", "The programs in `bin` contain the Rust standard library (MIT or Apache-2.0), musl (MIT) and the packages below.", ""]
if missing: out += ["These packages come without a license file, their license is:", ""] + [f"- {m}" for m in missing] + [""]
for text, names in sorted(texts.items(), key=lambda t: t[1]): out += ["## " + ", ".join(dict.fromkeys(names)), "", "```", text, "```", ""]
(here.parent / "THIRD-PARTY.md").write_text("\n".join(out))
print(len(used), "packages, without a license file:", missing)
