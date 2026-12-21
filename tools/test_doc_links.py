"""Every relative link and `#anchor` in the shipped Markdown must resolve."""
from __future__ import annotations

import re
import unittest
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parent.parent
LINK = re.compile(r"\]\(([^)\s]+)(?:\s+[^)]*)?\)")
SKIP_PREFIX = ("http://", "https://", "mailto:")
FENCE = re.compile(r"^\s*(```|~~~)")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")
HTML_ANCHOR = re.compile(r"""<a\s+[^>]*?(?:name|id)\s*=\s*["']([^"']+)["']""", re.I)
CLOSING_HASHES = re.compile(r"\s*#+\s*$")
# Inline markup that GitHub drops before building the anchor.
INLINE = (
    (re.compile(r"`([^`]*)`"), r"\1"),
    (re.compile(r"!\[([^\]]*)\]\([^)]*\)"), r"\1"),
    (re.compile(r"\[([^\]]*)\]\([^)]*\)"), r"\1"),
    (re.compile(r"<[^>]+>"), ""),
)


def markdown_files() -> list[Path]:
    files = list(ROOT.glob("*.md")) + list((ROOT / "docs").rglob("*.md"))
    return sorted(set(files))


def slugify(heading: str) -> str:
    """The anchor GitHub generates: markup dropped, punctuation removed, spaces hyphenated."""
    text = CLOSING_HASHES.sub("", heading.strip())
    for pattern, replacement in INLINE:
        text = pattern.sub(replacement, text)
    text = re.sub(r"[*_~]", "", text)
    text = re.sub(r"[^\w\s-]", "", text.lower(), flags=re.UNICODE)
    return re.sub(r"\s+", "-", text.strip())


def anchors(path: Path) -> set[str]:
    """Anchors of one Markdown file; repeated headings get GitHub's -1, -2 suffixes."""
    text = path.read_text(encoding="utf-8")
    found = set(HTML_ANCHOR.findall(text))
    seen: dict[str, int] = {}
    fenced = False
    for line in text.splitlines():
        if FENCE.match(line):
            fenced = not fenced
            continue
        if fenced:
            continue
        heading = HEADING.match(line)
        if not heading:
            continue
        slug = slugify(heading.group(2))
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        found.add(slug if count == 0 else f"{slug}-{count}")
    return found


def broken_links(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8")
    broken = []
    for target in LINK.findall(text):
        if target.startswith(SKIP_PREFIX):
            continue
        location, _, fragment = target.partition("#")
        fragment = unquote(fragment)
        clean = unquote(location)
        resolved = path if not clean else (path.parent / clean).resolve()
        if not resolved.exists():
            broken.append(target)
            continue
        if not fragment:
            continue
        if resolved.suffix != ".md":
            continue
        if fragment not in anchors(resolved):
            broken.append(target)
    return broken


class DocumentLinkTests(unittest.TestCase):
    def test_relative_links_resolve(self) -> None:
        offenders = {}
        for path in markdown_files():
            missing = broken_links(path)
            if missing:
                offenders[str(path.relative_to(ROOT))] = missing
        self.assertEqual(offenders, {}, f"broken relative links: {offenders}")


if __name__ == "__main__":
    unittest.main()
