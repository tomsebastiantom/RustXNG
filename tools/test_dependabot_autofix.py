import unittest

from dependabot_autofix import (
    COMMENT_MARKER,
    is_allowed_path,
    render_comment,
    validate_patch,
    validate_summary,
)


class DependabotAutofixTests(unittest.TestCase):
    def test_allowed_paths(self):
        self.assertTrue(is_allowed_path("src/main.rs"))
        self.assertTrue(is_allowed_path("docs/guide.md"))
        self.assertFalse(is_allowed_path(".github/workflows/ci.yml"))
        self.assertFalse(is_allowed_path(".github/README.md"))
        self.assertFalse(is_allowed_path("Cargo.toml"))
        self.assertFalse(is_allowed_path("../escape.rs"))
        self.assertFalse(is_allowed_path("/abs/main.rs"))
        self.assertFalse(is_allowed_path("src\\main.rs"))

    def test_validate_patch_accepts_rs_and_md_edits(self):
        patch = """diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1 +1 @@
-let x=1;
+let x = 1;
diff --git a/README.md b/README.md
index 3333333..4444444 100644
--- a/README.md
+++ b/README.md
@@ -1 +1 @@
-#  Title
+# Title
"""
        self.assertEqual(validate_patch(patch), ["README.md", "src/lib.rs"])

    def test_validate_patch_rejects_disallowed_or_unsafe_changes(self):
        cases = [
            """diff --git a/Cargo.toml b/Cargo.toml
index 1111111..2222222 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1 +1 @@
-a = "1"
+a = "2"
""",
            """diff --git a/src/lib.rs b/src/lib.rs
deleted file mode 100644
index 1111111..0000000
--- a/src/lib.rs
+++ /dev/null
@@ -1 +0,0 @@
-fn a() {}
""",
            """diff --git a/src/a.rs b/src/b.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/b.rs
@@ -1 +1 @@
-fn a() {}
+fn b() {}
""",
            """diff --git a/src/lib.rs b/src/lib.rs
new mode 100755
index 1111111..2222222
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1 +1 @@
-fn a() {}
+fn a() {}
""",
            """diff --git a/.github/SECURITY.md b/.github/SECURITY.md
index 1111111..2222222 100644
--- a/.github/SECURITY.md
+++ b/.github/SECURITY.md
@@ -1 +1 @@
-a
+b
""",
            """diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
Binary files a/src/lib.rs and b/src/lib.rs differ
""",
        ]
        for patch in cases:
            with self.subTest(patch=patch.splitlines()[0]):
                with self.assertRaises(ValueError):
                    validate_patch(patch)

    def test_validate_patch_allows_empty(self):
        self.assertEqual(validate_patch(""), [])
        self.assertEqual(validate_patch("\n"), [])

    def test_validate_summary(self):
        sha = "a" * 40
        valid = validate_summary(
            {
                "pr_number": 181,
                "head_ref": "dependabot/cargo/rusqlite-0.44.0",
                "head_sha": sha,
                "remaining_errors": ["clippy"],
            }
        )
        self.assertEqual(valid["pr_number"], 181)
        for bad in (
            {"pr_number": 0, "head_ref": "dependabot/x", "head_sha": sha},
            {"pr_number": True, "head_ref": "dependabot/x", "head_sha": sha},
            {"pr_number": 1, "head_ref": "main", "head_sha": sha},
            {"pr_number": 1, "head_ref": "dependabot/x", "head_sha": "short"},
            {"pr_number": 1, "head_ref": "dependabot/x", "head_sha": sha, "remaining_errors": "clippy"},
        ):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    validate_summary(bad)

    def test_render_comment(self):
        msg = render_comment("abcdef1234567890", ["src/lib.rs"], ["clippy"], used_custom_token=False)
        self.assertTrue(msg.startswith(COMMENT_MARKER))
        self.assertIn("abcdef123456", msg)
        self.assertIn("src/lib.rs", msg)
        self.assertIn("AUTOFIX_TOKEN", msg)
        self.assertIn("clippy", msg)

        msg_pat = render_comment("abcdef1234567890", ["src/lib.rs"], [], used_custom_token=True)
        self.assertNotIn("AUTOFIX_TOKEN", msg_pat)
        self.assertNotIn("Remaining checks", msg_pat)


if __name__ == "__main__":
    unittest.main()
