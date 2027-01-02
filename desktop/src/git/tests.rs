// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use std::fs;
use std::path::PathBuf;

pub(super) struct Repo(pub(super) PathBuf);

impl Repo {
    pub(super) fn new() -> Self {
        let folder = std::env::temp_dir().join(format!(
            "namvan-git-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&folder).unwrap();
        let folder = folder.join("repo");
        fs::create_dir(&folder).unwrap();
        let repo = Self(folder.canonicalize().unwrap());
        assert!(changes(repo.folder()).is_err());
        output(git(repo.folder()).args(["init", "-q", "-b", "main"]), false).unwrap();
        assert_eq!(changes(repo.folder()).unwrap()["files"], json!([]));
        repo
    }
    pub(super) fn folder(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}

#[test]
fn separate_index_and_worktree_in_a_subfolder_without_writing_the_index() {
    let repo = Repo::new();
    let project = repo.0.join("project folder");
    fs::create_dir(&project).unwrap();
    fs::write(repo.0.join("outside"), "outside\n").unwrap();
    let folder = project.to_str().unwrap();
    let name = "-a file\n[1].txt";
    fs::write(project.join(name), "index\n").unwrap();
    output(git(folder).args(["add", "--", name]), false).unwrap();
    fs::write(project.join(name), "worktree\n").unwrap();
    let index = repo.0.join(".git/index");
    let original = fs::read(&index).unwrap();
    assert_eq!(
        changes(folder).unwrap()["files"],
        json!([
            {"kind":"staged","path":name,"status":"A"},
            {"kind":"unstaged","path":name,"status":"M"},
        ])
    );
    let staged = patch(folder, name, "staged").unwrap();
    assert!(staged.contains("+index\n") && !staged.contains("worktree"));
    assert!(patch(folder, name, "unstaged")
        .unwrap()
        .contains("-index\n+worktree\n"));
    assert!(patch(folder, name, "untracked").is_err());
    fs::remove_file(project.join(name)).unwrap();
    assert_eq!(changes(folder).unwrap()["files"][1]["status"], "D");
    assert!(patch(folder, name, "unstaged")
        .unwrap()
        .contains("-index\n"));
    assert_eq!(fs::read(index).unwrap(), original);
}

#[test]
fn untracked_previews_recheck_ignore_rules_paths_and_file_types() {
    let repo = Repo::new();
    let folder = repo.folder();
    fs::write(repo.0.join(".gitignore"), "ignored\n").unwrap();
    fs::write(repo.0.join("ignored"), "not shown").unwrap();
    fs::write(repo.0.join("-"), "new\n").unwrap();
    fs::write(repo.0.join("binary"), [0, 1, 2, 3]).unwrap();
    std::os::unix::fs::symlink("ignored", repo.0.join("link")).unwrap();
    std::os::unix::fs::symlink(".git", repo.0.join("alias")).unwrap();
    let files = changes(folder).unwrap();
    let files = files["files"].as_array().unwrap();
    assert!(files
        .iter()
        .all(|f| f["kind"] == "untracked" && f["path"] != "ignored"));
    assert!(patch(folder, "-", "untracked").unwrap().contains("+new\n"));
    assert!(patch(folder, "binary", "untracked")
        .unwrap()
        .contains("Binary files"));
    let link = patch(folder, "link", "untracked").unwrap();
    assert!(link.contains("+ignored") && !link.contains("not shown"));
    for name in [
        "ignored",
        "alias/config",
        ".git/config",
        "/dev/null",
        "../outside",
        "",
        ".",
        "*",
    ] {
        assert!(patch(folder, name, "untracked").is_err(), "{name}");
    }
    assert!(patch(folder, "../outside", "staged").is_err());
    assert!(patch(folder, "-", "unknown").is_err());
}

#[test]
fn stage_one_literal_path_and_commit_only_the_reviewed_index() {
    use actions::{execute, plan, stage};
    let repo = Repo::new();
    let folder = repo.folder();
    let sub = repo.0.join("sub");
    fs::create_dir(&sub).unwrap();
    let name = "-a\n[1]";
    let file = sub.join(name);
    let scoped = sub.to_str().unwrap();
    fs::write(repo.0.join("outside"), "other").unwrap();
    fs::write(&file, "before\n").unwrap();
    let review = patch(scoped, name, "untracked").unwrap();
    fs::write(&file, "after\n").unwrap();
    assert!(stage(scoped, name, "untracked", &review).is_err());
    assert!(stage(folder, "sub", "untracked", "").is_err());
    assert!(stage(scoped, "../outside", "untracked", "").is_err());
    stage(
        scoped,
        name,
        "untracked",
        &patch(scoped, name, "untracked").unwrap(),
    )
    .unwrap();
    let expected = plan(scoped, "commit").unwrap();
    assert_eq!(expected["files"][0]["path"], name);
    assert_eq!(expected["files"].as_array().unwrap().len(), 1);
    fs::write(&file, "latest\n").unwrap();
    stage(
        scoped,
        name,
        "unstaged",
        &patch(scoped, name, "unstaged").unwrap(),
    )
    .unwrap();
    assert!(execute(scoped, &expected, "stale", "", "").is_err());
    let expected = plan(scoped, "commit").unwrap();
    fs::write(&file, "unstaged\n").unwrap();
    execute(scoped, &expected, "Add example", "Body", "").unwrap();
    assert_eq!(
        output(
            git(folder).args(["show", &format!("HEAD:sub/{name}")]),
            false
        )
        .unwrap(),
        b"latest\n"
    );
    assert_eq!(fs::read(&file).unwrap(), b"unstaged\n");
    output(git(folder).args(["add", "outside"]), false).unwrap();
    assert!(plan(scoped, "commit").unwrap_err().contains("outside"));
    assert!(execute(folder, &expected, "stale", "", "").is_err());
}

#[test]
fn staging_a_deletion_does_not_add_the_directory_that_replaced_it() {
    use actions::{execute, plan, stage};
    let repo = Repo::new();
    let folder = repo.folder();
    let path = repo.0.join("example");
    fs::write(&path, "old").unwrap();
    output(git(folder).args(["add", "example"]), false).unwrap();
    execute(folder, &plan(folder, "commit").unwrap(), "Add file", "", "").unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("new"), "new").unwrap();
    let add = patch(folder, "example/new", "untracked").unwrap();
    assert!(stage(folder, "example/new", "untracked", &add).is_err());
    let deletion = patch(folder, "example", "unstaged").unwrap();
    stage(folder, "example", "unstaged", &deletion).unwrap();
    assert_eq!(
        changes(folder).unwrap()["files"],
        json!([
            {"path":"example", "kind":"staged", "status":"D"},
            {"path":"example/new", "kind":"untracked", "status":"?"}
        ])
    );
    stage(folder, "example/new", "untracked", &add).unwrap();
}

#[test]
fn worktree_starts_at_head_and_push_names_only_its_reviewed_branch() {
    use actions::{execute, plan};
    let repo = Repo::new();
    let folder = repo.folder();
    let sub = repo.0.join("some files");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("f"), "committed").unwrap();
    output(git(folder).args(["add", "."]), false).unwrap();
    execute(folder, &plan(folder, "commit").unwrap(), "Add file", "", "").unwrap();
    fs::write(sub.join("f"), "local").unwrap();
    for branch in [
        "--force",
        "../escape",
        "@{-1}",
        "bad branch",
        "HEAD",
        "main",
    ] {
        assert!(worktree(folder, branch).is_err(), "{branch}");
    }
    let other = worktree(sub.to_str().unwrap(), "test/parallel").unwrap();
    let from_root = worktree(folder, "second").unwrap();
    for path in [&other, &from_root] {
        assert_eq!(fs::canonicalize(path).unwrap().to_str().unwrap(), path);
    }
    assert!(worktree(folder, "test-parallel").is_err());
    assert_eq!(fs::read(Path::new(&other).join("f")).unwrap(), b"committed");
    fs::write(Path::new(&other).join("f"), "new").unwrap();
    assert_eq!(fs::read(sub.join("f")).unwrap(), b"local");
    let bare = repo.0.parent().unwrap().join("origin.git");
    output(git(folder).args(["init", "-q", "--bare"]).arg(&bare), false).unwrap();
    output(
        git(folder).args(["remote", "add", "origin"]).arg(&bare),
        false,
    )
    .unwrap();
    let expected = plan(&other, "push").unwrap();
    assert_eq!(expected["branch"], "test/parallel");
    assert!(execute(folder, &expected, "", "", "").is_err());
    execute(&other, &expected, "", "", "").unwrap();
    let heads = output(git(folder).args(["ls-remote", "--heads", "origin"]), false).unwrap();
    assert_eq!(
        String::from_utf8(heads).unwrap(),
        format!(
            "{}\trefs/heads/test/parallel\n",
            expected["head"].as_str().unwrap()
        )
    );
    assert!(plan(folder, "pr").is_err());
    output(
        git(folder).args([
            "remote",
            "set-url",
            "origin",
            "https://git@github.com/example/repo.git?query=sample",
        ]),
        false,
    )
    .unwrap();
    let pr = plan(&other, "pr").unwrap();
    assert_eq!(pr["remote"], "github.com/example/repo");
    assert!(!pr.to_string().contains("sample"));
    output(
        git(folder).args([
            "remote",
            "set-url",
            "--push",
            "origin",
            "git@github.com:example/repo.git",
        ]),
        false,
    )
    .unwrap();
    assert_eq!(plan(&other, "pr").unwrap(), pr);
    assert_eq!(
        plan(&other, "push").unwrap()["remote"],
        "github.com:example/repo.git"
    );
    assert!(execute(&other, &pr, "Title", "", "-B").is_err());
    assert!(execute(&other, &expected, "", "", "").is_err());
}
