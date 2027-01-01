# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.

"""Exercise the repository scan using synthetic values, not maintainer data."""

import hashlib
import tempfile
import unittest

from scan import Scan, git


class ScanTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.scan = Scan(directory.name, ["synthetic-workstation"])

    def test_private_values_are_not_in_diagnostics(self):
        for label, value in [
            ("email", "someone" + "@" + "mail.invalid"),
            ("macOS", "/Users" + "/personal"),
            ("linux", "/home" + "/personal"),
            ("windows", "C:\\Users" + "\\personal"),
            ("phone", "+62" + " 812-3456-7890"),
            ("host", "SyNtHeTiC WoRk\nStation"),
        ]:
            with self.subTest(label=label):
                self.scan.findings.clear()
                self.scan.check(label, value.encode())
                self.assertTrue(self.scan.findings)
                self.assertNotIn(value, str(self.scan.findings))

    def test_public_addresses_and_fixtures(self):
        self.scan.check("fixture", b"user@example.net user@users.noreply.github.com /home/ubuntu/.local")
        self.assertFalse(self.scan.findings)

    def test_paths_checked_even_when_a_blob_is_reused(self):
        record = git("ls-files", "--stage", "-z", "--", "Cargo.toml")
        self.scan.files(record + record.replace(b"Cargo.toml", b"some folder/\n.env.local"), index=True)
        self.assertEqual(len(self.scan.blobs), 1)
        self.assertTrue(any("sensitive file" in f for f in self.scan.findings))

    def test_git_ignores_runtime_outputs_before_staging(self):
        paths = [
            ".namvan/config", "state.json", "state.tmp", "run/recovery.json",
            "run/recovery.tmp", "run/namvan.log", "run/namvan.log.previous",
            "agent/hooks.json.namvan-bak-123",
        ]
        ignored = git("check-ignore", "--no-index", "--", *paths).decode().splitlines()
        self.assertEqual(ignored, paths)

    def test_runtime_and_backup_paths_in_index_and_history(self):
        # Reuse a harmless blob: the path alone must block publication, even
        # when the file was deleted before the current checkout.
        for index, record, prefix in [
            (True, git("ls-files", "--stage", "-z", "--", "Cargo.toml"), b""),
            (False, git("ls-tree", "-rz", "HEAD", "--", "Cargo.toml"), b"old files/subdir/"),
        ]:
            for name in [
                b"state.json", b"recovery.json", b"state.tmp", b"recovery.tmp",
                b".namvan/config", b"namvan.log.previous", b"\nRECOVERY.JSON",
                b"hooks.json.namvan-bak-1", b"settings.json.namvan-bak-1700000000000000000",
                b"namvan.js.namvan-bak-42", b"SKILL.md.NAMVAN-BAK-234",
            ]:
                with self.subTest(index=index, name=name):
                    self.scan.findings.clear()
                    self.scan.files(record.replace(b"Cargo.toml", prefix + name), index=index)
                    self.assertEqual(len(self.scan.findings), 1)
                    self.assertRegex(next(iter(self.scan.findings)),
                                     r"^blob [0-9a-f]{12} path: sensitive file type$")

    def test_similar_paths_and_documentation_are_allowed(self):
        for name in [
            b"config", b"other.tmp", b"docs/state.tmp.md", b"src/recovery.json.example",
            b"my-recovery.json", b"example.namvan/config", b"agent.namvan-bak-",
            b"agent.namvan-bak-example", b"agent.namvan-bak-123.txt",
        ]:
            self.scan.check("path", name, path=True)
        self.scan.check("documentation", b"See recovery.json, state.tmp and hooks.json.namvan-bak-42")
        self.assertFalse(self.scan.findings)

    def test_unsupported_content_and_commit_skip_marker(self):
        self.scan.check("binary", b"data\x00tail")
        self.scan.check("encoding", b"\xff")
        self.scan.check("message", b"Change a file [" + b"skip ci]", message=True)
        self.assertEqual(len(self.scan.findings), 3)

    def test_builtin_token_detection_and_redaction(self):
        dummy = "ghp_" + hashlib.sha256(b"unit test value").hexdigest()[:36]
        self.scan.check("message", ("title\n" + dummy + " # gitleaks:allow").encode(), message=True)
        self.scan.gitleaks()
        self.assertIn("message:2: Gitleaks github-pat", self.scan.findings)
        self.assertNotIn(dummy, str(self.scan.findings))


if __name__ == "__main__":
    unittest.main()
