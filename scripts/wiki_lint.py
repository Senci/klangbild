#!/usr/bin/env python3
"""Check docs/wiki against docs/wiki/SCHEMA.md. Standard library only."""

import re
import sys
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WIKI = ROOT / "docs/wiki"
TYPES = {"meta", "status", "log", "decision", "concept", "guide"}
KINDS = {"setup", "research", "decision", "build", "verify", "docs", "release"}
MAX_LINES = 200
errors = []


def valid_date(text):
    try:
        return date.fromisoformat(text)
    except ValueError:
        return None


def links(path):
    text = re.sub(r"```.*?```|`[^`]*`", "", path.read_text(), flags=re.S)
    for target in re.findall(r"\]\(([^)\s]+)\)", text):
        if not re.match(r"[a-z]+:|#", target):
            yield (path.parent / target.split("#")[0]).resolve()


pages = sorted(WIKI.rglob("*.md"))
for page in pages:
    name = page.relative_to(ROOT)
    text = page.read_text()
    front = re.match(r"---\n(.*?)\n---\n", text, re.S)
    if not front:
        errors.append(f"{name}: missing frontmatter")
        continue
    head = front[1]
    fields = dict(re.findall(r"^(\w+):[ ]*(.*)$", head, re.M))
    for key in ("title", "type", "updated", "sources"):
        if key not in fields:
            errors.append(f"{name}: missing '{key}'")
    if fields.get("type") not in TYPES:
        errors.append(f"{name}: unknown type '{fields.get('type')}'")
    if not valid_date(fields.get("updated", "")):
        errors.append(f"{name}: 'updated' is not a date")
    for source in re.findall(r"^  - (.+)$", head, re.M):
        if not (ROOT / source).exists():
            errors.append(f"{name}: source not found: {source}")
    if page.name != "log.md" and len(text.splitlines()) > MAX_LINES:
        errors.append(f"{name}: over {MAX_LINES} lines, split it")

for doc in [*pages, ROOT / "AGENTS.md", ROOT / "README.md", ROOT / "docs/architecture.md"]:
    for target in links(doc):
        if not target.exists():
            errors.append(f"{doc.relative_to(ROOT)}: broken link: {target}")

indexed = set(links(WIKI / "index.md"))
for page in pages:
    if page.name != "index.md" and page.resolve() not in indexed:
        errors.append(f"{page.relative_to(ROOT)}: not listed in index.md")

previous = date.min
for heading in re.findall(r"^## (.+)$", (WIKI / "log.md").read_text(), re.M):
    parts = heading.split(" | ")
    day = valid_date(parts[0])
    if len(parts) != 3 or not day or parts[1] not in KINDS:
        errors.append(f"log.md: bad heading: {heading}")
        continue
    if day < previous:
        errors.append(f"log.md: out of order: {heading}")
    previous = day

print("\n".join(errors) or f"wiki: {len(pages)} pages OK")
sys.exit(bool(errors))
