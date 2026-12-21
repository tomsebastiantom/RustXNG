#!/usr/bin/env python3
"""Validate and summarize unprivileged Dependabot lint auto-fix artifacts."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path, PurePosixPath

ALLOWED_SUFFIXES = (".rs", ".md")
DENIED_PREFIXES = (".github/",)
COMMENT_MARKER = "<!-- rustxng-dependabot-lint-autofix -->"
FORBIDDEN_DIFF_PREFIXES = (
    "new file mode ",
    "deleted file mode ",
    "old mode ",
    "new mode ",
    "copy from ",
    "copy to ",
    "rename from ",
    "rename to ",
    "similarity index ",
    "dissimilarity index ",
    "Binary files ",
    "GIT binary patch",
)


def is_allowed_path(raw: str) -> bool:
    """Return True only for safe repo-relative .rs/.md paths outside .github/."""
    if not raw or raw.startswith("/") or "\\" in raw or "\x00" in raw:
        return False
    parsed = PurePosixPath(raw)
    if any(part in ("", ".", "..") for part in parsed.parts):
        return False
    normalized = parsed.as_posix()
    if any(normalized.startswith(prefix) for prefix in DENIED_PREFIXES):
        return False
    return normalized.endswith(ALLOWED_SUFFIXES)


def _strip_prefix(token: str, prefix: str) -> str | None:
    if not token.startswith(prefix):
        return None
    return token[len(prefix) :]


def validate_patch(patch_text: str) -> list[str]:
    """Validate a unified diff and return the sorted list of modified paths."""
    if not patch_text.strip():
        return []
    paths: set[str] = set()
    in_header = False
    a_path: str | None = None
    b_path: str | None = None

    def flush_header() -> None:
        nonlocal in_header, a_path, b_path
        if in_header:
            if not a_path or not b_path or a_path != b_path:
                raise ValueError(f"unsafe or mismatched diff paths: {a_path!r} vs {b_path!r}")
            if not is_allowed_path(a_path):
                raise ValueError(f"disallowed path in patch: {a_path!r}")
            paths.add(a_path)
            in_header = False
            a_path = None
            b_path = None

    for line in patch_text.splitlines():
        if line.startswith("diff --git "):
            flush_header()
            parts = line.split(" ")
            if len(parts) != 4:
                raise ValueError(f"unsupported diff header: {line!r}")
            a_tok = _strip_prefix(parts[2], "a/")
            b_tok = _strip_prefix(parts[3], "b/")
            if not a_tok or not b_tok or a_tok != b_tok:
                raise ValueError(f"unsafe or mismatched diff header: {line!r}")
            if not is_allowed_path(a_tok):
                raise ValueError(f"disallowed path in patch: {a_tok!r}")
            in_header = True
            a_path = a_tok
            b_path = b_tok
            continue

        if not in_header:
            if line.startswith(("+", "-", "@@", " ", "\\ No newline")):
                continue
            raise ValueError(f"unexpected line outside diff header: {line!r}")

        if line.startswith(FORBIDDEN_DIFF_PREFIXES):
            raise ValueError(f"forbidden patch directive: {line!r}")
        if line.startswith("--- "):
            tok = _strip_prefix(line[4:], "a/")
            if tok != a_path:
                raise ValueError(f"mismatched --- path: {line!r}")
        elif line.startswith("+++ "):
            tok = _strip_prefix(line[4:], "b/")
            if tok != b_path:
                raise ValueError(f"mismatched +++ path: {line!r}")
        elif line.startswith("@@ "):
            flush_header()
        elif line.startswith("index "):
            continue
        else:
            raise ValueError(f"unsupported diff header line: {line!r}")

    flush_header()
    return sorted(paths)


def validate_summary(data: dict) -> dict:
    """Validate summary.json metadata emitted by dependabot-lint-fix."""
    pr_number = data.get("pr_number")
    head_ref = data.get("head_ref")
    head_sha = data.get("head_sha")
    remaining = data.get("remaining_errors", [])
    if not isinstance(pr_number, int) or isinstance(pr_number, bool) or pr_number <= 0:
        raise ValueError(f"invalid pr_number: {pr_number!r}")
    if not isinstance(head_ref, str) or not head_ref.startswith("dependabot/"):
        raise ValueError(f"invalid head_ref: {head_ref!r}")
    if not isinstance(head_sha, str) or len(head_sha) != 40 or not all(c in "0123456789abcdef" for c in head_sha):
        raise ValueError(f"invalid head_sha: {head_sha!r}")
    if not isinstance(remaining, list) or not all(isinstance(item, str) for item in remaining):
        raise ValueError(f"invalid remaining_errors: {remaining!r}")
    return {
        "pr_number": pr_number,
        "head_ref": head_ref,
        "head_sha": head_sha,
        "remaining_errors": remaining,
    }


def render_comment(
    applied_sha: str | None,
    changed_files: list[str],
    remaining_errors: list[str],
    used_custom_token: bool,
) -> str:
    """Format the upsertable PR status comment for Dependabot lint auto-fix."""
    lines = [COMMENT_MARKER, "### Dependabot lint auto-fix"]
    if applied_sha:
        lines.append(f"Applied safe lint fixes in `{applied_sha[:12]}`:")
        lines.extend(f"- `{path}`" for path in changed_files)
        if not used_custom_token:
            lines.append("")
            lines.append(
                "Note: pushed with `GITHUB_TOKEN`, so `pull_request` checks do not "
                "re-trigger automatically. Configure `AUTOFIX_TOKEN` or rerun CI manually."
            )
    if remaining_errors:
        lines.append("")
        lines.append("Remaining checks that could not be auto-fixed:")
        lines.extend(f"- `{name}`" for name in remaining_errors)
    return "\n".join(lines)


def _cmd_validate(args: argparse.Namespace) -> int:
    summary = validate_summary(json.loads(Path(args.summary).read_text(encoding="utf-8")))
    patch_path = Path(args.patch)
    patch_text = patch_path.read_text(encoding="utf-8") if patch_path.exists() else ""
    paths = validate_patch(patch_text)
    result = {
        **summary,
        "has_patch": bool(paths),
        "changed_files": paths,
    }
    print(json.dumps(result))
    return 0


def _cmd_check_paths(args: argparse.Namespace) -> int:
    bad = [p for p in args.paths if not is_allowed_path(p)]
    if bad:
        print(f"disallowed paths: {bad}", file=sys.stderr)
        return 1
    return 0


def _cmd_comment(args: argparse.Namespace) -> int:
    summary = json.loads(Path(args.summary).read_text(encoding="utf-8"))
    text = render_comment(
        applied_sha=args.applied_sha or None,
        changed_files=summary.get("changed_files", []),
        remaining_errors=summary.get("remaining_errors", []),
        used_custom_token=args.used_custom_token,
    )
    print(text)
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)

    p_val = sub.add_parser("validate")
    p_val.add_argument("--summary", required=True)
    p_val.add_argument("--patch", required=True)
    p_val.set_defaults(func=_cmd_validate)

    p_paths = sub.add_parser("check-paths")
    p_paths.add_argument("paths", nargs="*")
    p_paths.set_defaults(func=_cmd_check_paths)

    p_cmt = sub.add_parser("comment")
    p_cmt.add_argument("--summary", required=True)
    p_cmt.add_argument("--applied-sha", default="")
    p_cmt.add_argument("--used-custom-token", action="store_true")
    p_cmt.set_defaults(func=_cmd_comment)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
