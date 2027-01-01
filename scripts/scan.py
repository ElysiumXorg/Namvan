# Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.

"""Scan Git objects before sharing them. Never print repository text or private patterns."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unicodedata


EMAIL = re.compile(r"[\w.+%-]+@(?:[\w-]+\.)+[a-z]{2,}", re.I)
PUBLIC_EMAIL = re.compile(
    r"debi@elysiumx\.org|[\w.+%-]+@users\.noreply\.github\.com|"
    r"(?:noreply|support|git)@github\.com|[\w.+%-]+@example\.(?:com|net|org)", re.I
)
HOME = re.compile(r"(?:[/\\]+users[/\\]+|/home/)([\w.-]+)", re.I)
MOBILE = re.compile(r"(?<![\w.])(?:\+?62|0)[ -]?8[1-9](?:[ -]?\d){7,11}(?!\w)")
SENSITIVE_PATH = re.compile(
    r"(?:^|/)\s*(?:\.env(?:\..*)?|private-patterns|\.netrc|\.npmrc|id_rsa|id_ed25519|"
    r"namvan\.log(?:\.previous)?|(?:state|recovery)\.(?:json|tmp)|(?:\.namvan|target)/.*)$|"
    r"\.namvan-bak-[0-9]+$|"
    r"\.(?:key|pem|p12|pfx|p8|keychain-db|log|crash|ips|zip|tar|gz|xz|7z|rar|dmg|pdf)$", re.I | re.S
)
SKIP_CI = re.compile(r"\[(?:skip ci|ci skip|no ci|skip actions|actions skip)\]|^\s*skip-checks\s*:\s*true\b", re.I | re.M)


def git(*args):
    # Only object IDs from Git are used as operands. A replacement object must
    # not hide the original content that would be sent by a push.
    return subprocess.run(["git", "--no-replace-objects", *args], check=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout


def normalized(text):
    return "".join(c for c in unicodedata.normalize("NFKC", text).casefold() if c.isalnum())


def patterns(extra):
    path = Path(os.fsdecode(git("rev-parse", "--git-path", "info/private-patterns").rstrip(b"\n")))
    try:
        extra += "\n" + path.read_text(encoding="utf-8")
    except FileNotFoundError:
        pass
    lines = (line.partition("#")[0].strip() for line in extra.splitlines())
    return [line for line in lines if line]


class Scan:
    def __init__(self, folder, private):
        self.folder = Path(folder)
        self.private = [(p.casefold(), normalized(p)) for p in private]
        self.labels = {}
        self.findings = set()
        self.paths = set()
        self.blobs = set()

    def check(self, label, data, *, path=False, message=False):
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            self.findings.add(f"{label}: not UTF-8; cannot scan")
            return
        if "\0" in text:
            self.findings.add(f"{label}: binary content; cannot scan")
            return
        if path and SENSITIVE_PATH.search(text):
            self.findings.add(f"{label}: sensitive file type")
        if message and SKIP_CI.search(text):
            self.findings.add(f"{label}: CI skip marker")
        if self.private:
            folded, compact = text.casefold(), normalized(text)
            for number, (literal, key) in enumerate(self.private, 1):
                if literal in folded or (len(key) >= 4 and key in compact):
                    self.findings.add(f"{label}: private pattern #{number}")
        for line_no, line in enumerate(text.splitlines(), 1):
            if any(not PUBLIC_EMAIL.fullmatch(addr) for addr in EMAIL.findall(line)):
                self.findings.add(f"{label}:{line_no}: non-public email")
            for match in HOME.finditer(line):
                # The Pi detection fixtures use the stock Ubuntu home directory.
                if match.group(0) != "/home/ubuntu":
                    self.findings.add(f"{label}:{line_no}: personal home path")
            if MOBILE.search(line):
                self.findings.add(f"{label}:{line_no}: possible Indonesian mobile number")

        # Numbered inputs keep file names out of reports and avoid path-based
        # exclusions. Include metadata and paths in the same Gitleaks pass.
        name = f"{len(self.labels)}.txt"
        self.labels[name] = label
        (self.folder / name).write_bytes(data)

    def files(self, records, *, index=False):
        for record in records.split(b"\0"):
            if not record:
                continue
            meta, path = record.split(b"\t", 1)
            if index:
                mode, oid, stage = meta.split()
                if stage != b"0":
                    raise RuntimeError("Unresolved Git index; scan incomplete.")
                kind = b"blob"
            else:
                mode, kind, oid = meta.split()
            label = "blob " + oid[:12].decode("ascii")
            if path not in self.paths:
                self.paths.add(path)
                self.check(label + " path", path, path=True)
            if mode == b"160000" or kind != b"blob":
                self.findings.add(f"{label}: cannot scan submodule or unresolved entry")
            elif oid not in self.blobs:
                self.blobs.add(oid)
                self.check(label, git("cat-file", "blob", oid))

    def index(self):
        # Unlike the working tree, the index also handles partially staged files.
        self.files(git("ls-files", "--stage", "-z"), index=True)

    def staged(self, message):
        self.index()
        for role in ("AUTHOR", "COMMITTER"):
            self.check(role.lower(), git("var", f"GIT_{role}_IDENT"))
        self.check("branch", git("rev-parse", "--abbrev-ref", "HEAD"))
        if message:
            self.check("commit message", message.encode(), message=True)

    def history(self):
        if git("rev-parse", "--is-shallow-repository").strip() != b"false":
            raise RuntimeError("Full Git history is required; this clone is shallow.")
        self.index()
        # Include a detached checkout (notably the PR merge commit), both parents
        # of every merge, and files deleted before the final commit. Scan each
        # distinct path and blob only once, even when a file was renamed.
        for oid in git("rev-list", "--all", "HEAD").splitlines():
            self.check("commit " + oid[:12].decode(), git("cat-file", "commit", oid), message=True)
            self.files(git("ls-tree", "-rz", oid))
        refs = git("for-each-ref", "--format=%(objecttype) %(objectname) %(refname)")
        for n, entry in enumerate(refs.splitlines(), 1):
            kind, oid, name = entry.split(b" ", 2)
            self.check(f"ref #{n}", name)
            while kind == b"tag":
                tag = git("cat-file", "tag", oid)
                self.check("tag " + oid[:12].decode(), tag, message=True)
                oid = tag.splitlines()[0].split()[1]
                kind = git("cat-file", "-t", oid).strip()
            if kind != b"commit":
                self.findings.add(f"ref #{n}: does not point to a commit")

    def gitleaks(self):
        # Use the built-in rules, not settings or inline exceptions in a PR.
        env = os.environ.copy()
        env.pop("GITLEAKS_CONFIG", None)
        env.pop("GITLEAKS_CONFIG_TOML", None)
        result = subprocess.run([
            "gitleaks", "dir", ".", "--no-banner", "--no-color", "--redact",
            "--ignore-gitleaks-allow", "--log-level", "error", "--exit-code", "10",
            "--report-format", "json", "--report-path", "-",
        ], cwd=self.folder, env=env, capture_output=True)
        if result.returncode == 0:
            return
        if result.returncode != 10:
            raise RuntimeError(f"Gitleaks failed (exit {result.returncode})")
        leaks = json.loads(result.stdout)
        if not leaks:
            raise ValueError("missing Gitleaks results")
        for leak in leaks:
            label = self.labels[Path(leak["File"]).name]
            self.findings.add(f"{label}:{int(leak['StartLine'])}: Gitleaks {leak['RuleID']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("staged", "history"))
    parser.add_argument("--message", action="append", default=[])
    args = parser.parse_args()
    if not shutil.which("gitleaks"):
        sys.exit("Gitleaks is required (macOS: brew install gitleaks).")
    extra = os.environ.pop("NAMVAN_PRIVATE_PATTERNS", "")
    os.chdir(Path(__file__).resolve().parents[1])
    with tempfile.TemporaryDirectory(prefix="namvan-scan-") as folder:
        scan = Scan(folder, patterns(extra))
        if args.mode == "staged":
            scan.staged("\n\n".join(args.message))
        else:
            scan.history()
            if os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
                pr = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())["pull_request"]
                scan.check("PR branch", pr["head"]["ref"].encode())
                scan.check("PR title", pr["title"].encode(), message=True)
                scan.check("PR body", (pr.get("body") or "").encode(), message=True)
        scan.gitleaks()
        if scan.findings:
            for finding in sorted(scan.findings):
                print(finding, file=sys.stderr)
            return 1
        print(f"{args.mode}: checked {len(scan.blobs)} blobs; no secrets or personal data detected")
        return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError as e:
        sys.exit(f"Git {e.cmd[2]} failed (exit {e.returncode}); scan incomplete.")
    except RuntimeError as e:
        sys.exit(str(e))
    except (OSError, ValueError, KeyError, IndexError, TypeError) as e:
        sys.exit(f"Scan incomplete ({type(e).__name__}); check Git data and scanner inputs.")
