"""Generate notices from Cargo.lock, cargo registry sources and rust-docs."""
import os
from pathlib import Path
import subprocess
from html.parser import HTMLParser
import tomllib

root = Path(__file__).resolve().parents[1]
registry = Path(os.getenv("CARGO_HOME", Path.home()/".cargo")) / "registry/src"
docs = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()) / "share/doc/rust"
notices = {}
packages = []
for package in tomllib.loads((root/"Cargo.lock").read_text())["package"]:
    name, version = package["name"], package["version"]
    if name in ("desklink", "wasi", "r-efi"):  # no UEFI or WebAssembly targets in this distribution
        continue
    label = f"{name} {version}"
    directory = next(registry.glob(f"*/{name}-{version}"), None)
    if not directory:
        raise RuntimeError(f"Missing source for {label}")
    licenses = sorted(path for path in directory.iterdir() if path.is_file() and path.name.lower().startswith("license"))
    if not licenses:
        raise RuntimeError(f"Please check notices for {label}")
    packages.append(f"{label}  https://crates.io/crates/{name}/{version}")
    for path in licenses:
        text = path.read_text().strip()
        notices.setdefault(text, []).append(f"{label} ({path.name})")

class Text(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
    def handle_data(self, data):
        self.parts.append(data)
    def handle_endtag(self, tag):
        if tag in ("p", "li", "h1", "h2", "h3", "pre", "tr", "td", "summary"):
            self.parts.append("\n")

sections = ["DeskLink | Rust dependency notices", "\n".join(packages)]
for text, labels in notices.items():
    sections.append("\n".join(labels) + "\n\n" + text)
parser = Text()
parser.feed((docs/"COPYRIGHT-library.html").read_text())
sections.extend(["".join(parser.parts), (docs/"licenses/MIT.txt").read_text(),
                 (docs/"licenses/Apache-2.0.txt").read_text()])
output = "\n\n".join(section.strip() for section in sections)
(root/"ThirdPartyNotices.txt").write_text("\n".join(line.rstrip() for line in output.splitlines()).strip()+"\n")
