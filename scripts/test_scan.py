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
