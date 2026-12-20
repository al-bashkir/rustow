//! Spec §17.2 Scenario H — conflict detection (symlink part).

mod common;

use common::*;
use std::fs;

fn two() -> Fixture {
    let fx = Fixture::new();
    fx.write(".bashrc", "repo bash\n");
    fx.write(".zshrc", "repo zsh\n");
    fx
}

#[test]
fn default_skips_conflicts_deploys_the_rest_and_lists_conflicts_last() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(read(&fx.home_path(".bashrc")), "mine\n");
    assert!(is_symlink(&fx.home_path(".zshrc")));
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "  create ~/.zshrc  <- .zshrc (link)",
            "Conflicts:",
            "    skip ~/.bashrc  <- .bashrc (link): existing destination is not managed by rustow",
            "1 changed, 0 unchanged, 1 conflict",
        ],
        "{out:?}"
    );
    let quiet = fx.run(&["apply", "-q"]);
    assert_eq!(
        quiet.stdout,
        "Conflicts:\n    skip ~/.bashrc  <- .bashrc (link): existing destination is not managed by rustow\n"
    );
    let clean = Fixture::new();
    clean.write(".bashrc", "b\n");
    assert!(!clean.ok(&["apply"]).stdout.contains("Conflicts:"));
}

#[test]
fn abort_policy_conflict_exit_3_nothing_changed() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    let out = fx.run(&["apply", "--on-conflict", "abort"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stdout.contains("conflict") && out.stdout.contains(".bashrc"),
        "{out:?}"
    );
    assert!(out.stdout.contains("not managed by rustow"), "{out:?}");
    assert!(out.stdout.contains("conflicts found, nothing written"), "{out:?}");
    assert!(!out.stdout.contains("dry run"), "{out:?}");
    assert_eq!(read(&fx.home_path(".bashrc")), "mine\n");
    assert!(!fx.home_path(".zshrc").exists(), "abort policy changes nothing");
}

#[test]
fn unmanaged_symlink_conflict() {
    let fx = two();
    std::os::unix::fs::symlink("/somewhere/else", fx.home_path(".bashrc")).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(link_text(&fx.home_path(".bashrc")).to_str(), Some("/somewhere/else"));
}

#[test]
fn foreign_broken_symlink_conflict_then_force() {
    let fx = two();
    std::os::unix::fs::symlink("dotfiles/gone", fx.home_path(".bashrc")).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.contains("broken symlink"), "{out:?}");
    fx.ok(&["apply", "--force"]);
    assert_eq!(read(&fx.home_path(".bashrc")), "repo bash\n");
}

#[test]
fn adopts_existing_correct_symlink() {
    let fx = two();
    std::os::unix::fs::symlink("dotfiles/.bashrc", fx.home_path(".bashrc")).unwrap();
    let out = fx.ok(&["apply"]);
    assert!(out.stdout.contains("adopt"), "{out:?}");
    // Adopted links are managed: unlink removes them.
    fx.ok(&["unlink", ".bashrc"]);
    assert!(!is_symlink(&fx.home_path(".bashrc")));
}

#[test]
fn backup_moves_conflicting_file() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    let out = fx.ok(&["apply", "--backup"]);
    assert!(out.stdout.contains("backup"), "{out:?}");
    assert_eq!(read(&fx.home_path(".bashrc")), "repo bash\n");
    let backups: Vec<_> = walk(&fx.state.join("rustow/backups"));
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(read(&backups[0]), "mine\n");
    assert!(backups[0].ends_with("home/.bashrc"), "{backups:?}");
}

#[test]
fn force_never_replaces_dir() {
    let fx = two();
    fs::create_dir_all(fx.home_path(".bashrc/keep")).unwrap();
    let out = fx.run(&["apply", "--force"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(fx.home_path(".bashrc/keep").is_dir());
}

#[test]
fn unlink_removes_only_ours() {
    let fx = two();
    fx.ok(&["apply"]);
    fs::remove_file(fx.home_path(".zshrc")).unwrap();
    fx.write_home(".zshrc", "user replaced it\n");
    let out = fx.run(&["unlink"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(!fx.home_path(".bashrc").exists());
    assert_eq!(read(&fx.home_path(".zshrc")), "user replaced it\n");
    assert!(fx.repo.join(".bashrc").exists(), "sources are never removed");
}

/// Only a command that can resolve a conflict takes a conflict flag. Bare
/// `rustow` is `apply`, so it takes them too, but not before a command.
#[test]
fn conflict_flags_belong_to_commands_that_resolve_conflicts() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    for args in [
        &["status", "--force"][..],
        &["diff", "--backup"],
        &["check", "--on-conflict", "skip"],
        &["state", "export", "--on-conflict", "overwrite"],
        &["--force", "apply"],
    ] {
        let out = fx.run(args);
        assert_eq!(out.code, 2, "{args:?}\n{out:?}");
    }
    assert_eq!(read(&fx.home_path(".bashrc")), "mine\n");
    fx.ok(&["--force"]);
    assert!(
        is_symlink(&fx.home_path(".bashrc")),
        "bare rustow --force is apply --force"
    );
}

#[test]
fn removal_honors_abort_and_refuses_backup_and_force() {
    let fx = two();
    fx.ok(&["apply"]);
    fs::remove_file(fx.home_path(".zshrc")).unwrap();
    fx.write_home(".zshrc", "user replaced it\n");
    for cmd in [&["undeploy", "-y"][..], &["unlink"]] {
        let out = fx.run(&[cmd, &["--on-conflict", "abort"]].concat());
        assert_eq!(out.code, 3, "{cmd:?}\n{out:?}");
        assert!(out.stdout.contains("conflicts found, nothing written"), "{out:?}");
        assert!(is_symlink(&fx.home_path(".bashrc")), "abort removes nothing");
        for flag in [
            &["--backup"][..],
            &["--force"],
            &["--on-conflict", "overwrite"],
            &["--on-conflict", "backup"],
        ] {
            let out = fx.run(&[cmd, flag].concat());
            assert_eq!(out.code, 2, "{cmd:?} {flag:?}\n{out:?}");
            assert!(out.stderr.contains(flag[flag.len() - 1]), "{out:?}");
            assert!(is_symlink(&fx.home_path(".bashrc")), "a refused flag removes nothing");
        }
    }
    assert_eq!(read(&fx.home_path(".zshrc")), "user replaced it\n");
    let skip = fx.run(&["undeploy", "-y", "--on-conflict", "skip"]);
    assert_eq!(skip.code, 3, "{skip:?}");
    assert!(!is_symlink(&fx.home_path(".bashrc")), "skip removes the rest");
}

#[test]
fn records_under_another_target_are_reported_and_kept() {
    let fx = two();
    fx.ok(&["apply", ".bashrc"]);
    let t2 = fx.base.join("t2");
    fs::create_dir(&t2).unwrap();
    let t2 = t2.to_str().unwrap();
    fx.ok(&["--target", t2, "apply"]);
    let hint = format!(
        "{}, which is not under the current target; `rustow --target {} undeploy .bashrc` removes it",
        fx.home_path(".bashrc").display(),
        fx.home.display()
    );
    let status = fx.run(&["--target", t2, "status"]);
    assert_eq!(status.code, 0, "{status:?}");
    assert!(status.stderr.contains(&hint), "{status:?}");
    let json = fx.run(&["--target", t2, "--json", "unlink", "--dry-run"]);
    assert!(json.stdout.contains(&hint), "{json:?}");
    let out = fx.run(&["--target", t2, "undeploy", "-y"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stderr.contains(&hint), "{out:?}");
    assert!(is_symlink(&fx.home_path(".bashrc")), "outside the current target: kept");
    fx.ok(&["--target", fx.home.to_str().unwrap(), "undeploy", ".bashrc"]);
    assert!(!is_symlink(&fx.home_path(".bashrc")));
}

#[test]
fn unlink_removes_created_empty_dirs_only() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n[defaults]\nfold_directories = false\n");
    fx.write(".config/nvim/init.lua", "x");
    fx.write(".config/git/ignore", "y");
    fx.ok(&["apply"]);
    fx.write_home(".config/git/user-file", "keep");
    fx.ok(&["unlink"]);
    assert!(!fx.home_path(".config/nvim").exists(), "created and now empty");
    assert!(fx.home_path(".config/git/user-file").exists());
    assert!(fx.home_path(".config").is_dir());
}

#[test]
fn unlink_dry_run_changes_nothing() {
    let fx = two();
    fx.ok(&["apply"]);
    let out = fx.ok(&["unlink", "--dry-run"]);
    assert!(out.stdout.contains("remove"), "{out:?}");
    assert!(is_symlink(&fx.home_path(".bashrc")));
}

#[test]
fn unlink_handles_removed_source() {
    let fx = two();
    fx.ok(&["apply"]);
    fs::remove_file(fx.repo.join(".zshrc")).unwrap();
    fx.ok(&["unlink", ".zshrc"]);
    assert!(!is_symlink(&fx.home_path(".zshrc")));
    assert!(is_symlink(&fx.home_path(".bashrc")));
}

#[test]
fn missing_parent_without_create_directories_conflicts() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n[defaults]\ncreate_directories = false\n");
    fx.write(".config/x", "x");
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(!fx.home_path(".config").exists());
}

#[test]
fn second_run_is_locked_out_while_first_holds_lock() {
    let fx = two();
    fs::create_dir_all(fx.state.join("rustow")).unwrap();
    // Hold the lock of whatever repo id rustow computes by locking every *.lock it creates.
    fx.ok(&["apply"]);
    let lock = fs::read_dir(fx.state.join("rustow"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "lock"))
        .expect("lock file");
    let held = fs::OpenOptions::new().write(true).open(&lock).unwrap();
    held.try_lock().unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 4, "{out:?}");
    assert!(out.stderr.contains("another rustow"), "{out:?}");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// Spec §14.6: a home link is trust-checked like a system link. With a
/// root-owned target (as under `sudo -H`), a link into the user's
/// repository is refused. A dry run never writes, so /usr is safe here.
#[test]
fn home_link_into_a_repository_the_target_owner_does_not_own_is_untrusted() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("SKIP: root owns the repository too");
        return;
    }
    let fx = Fixture::new();
    fx.write(".bashrc", "x");
    fx.write(".t.tmpl", "y");
    let out = fx.run(&["--target", "/usr", "apply", "--dry-run"]);
    assert_eq!(out.code, 3, "{out:?}");
    let line = |src: &str| {
        out.stdout
            .lines()
            .find(|l| l.contains(src))
            .unwrap_or_else(|| panic!("no line for {src}: {out:?}"))
            .to_owned()
    };
    let plain = line("<- .bashrc");
    assert!(plain.contains("skip") && plain.contains("untrusted"), "{plain}");
    assert!(
        plain.contains("repository source") && plain.contains("rustow file add"),
        "{plain}"
    );
    assert!(!plain.contains("cache") && !plain.contains("template_rules"), "{plain}");
    let cached = line("<- .t.tmpl");
    assert!(
        cached.contains("untrusted") && cached.contains("cache entry"),
        "{cached}"
    );
    // The cache is safe for its owner: only a copy avoids the link to it.
    assert!(cached.contains("copy it instead"), "{cached}");
}

/// A cache directory that others can write is unsafe for everyone: the
/// hint says to fix it, not to copy the template.
#[test]
fn cache_writable_by_others_gets_a_hint_for_the_cache() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write(".t.tmpl", "y\n");
    fx.ok(&["apply"]);
    let rendered = fx.repo.join(".rustowcache/rendered");
    fs::set_permissions(&rendered, fs::Permissions::from_mode(0o777)).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stdout.contains("cache entry: ")
            && out
                .stdout
                .contains("rendered is writable by others; fix the permissions of that path"),
        "{out:?}"
    );
    assert!(!out.stdout.contains("copy it instead"), "{out:?}");
}

/// Review I5: a home symlink into a source that others can modify is
/// refused, as for cache-backed links. (A group-writable directory may be
/// trusted in a user-private group; see the next test.)
#[test]
fn home_link_into_writable_source_tree_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write(".config/app/x.conf", "x");
    let dir = fx.repo.join(".config/app");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o757)).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.contains("writable by others"), "{out:?}");
    assert!(!fx.home_path(".config/app/x.conf").exists());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    fx.ok(&["apply"]);
    assert!(
        is_symlink(&fx.home_path(".config/app")),
        "folded once the directory is safe"
    );
}

/// With umask 002, a repository is group-writable. That is trusted only
/// when the group is the user's private group (named like the user, no
/// other members); a shared primary group, as on some CI runners, is not.
/// Only HOME and below change: the state directory is outside it, so its
/// own check does not stop the run first.
#[test]
fn group_writable_repository_is_trusted_only_in_a_user_private_group() {
    use nix::unistd::{Group, User, geteuid};
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let src = fx.write(".config/app/x", "x\n");
    let user = User::from_uid(geteuid()).unwrap().expect("test user");
    let group = Group::from_gid(user.gid).unwrap().expect("primary group");
    let private = group.name == user.name && group.mem.iter().all(|m| *m == user.name);
    for p in src.ancestors().take_while(|p| p.starts_with(&fx.home)) {
        std::os::unix::fs::chown(p, None, Some(user.gid.as_raw())).unwrap();
        let mode = fs::metadata(p).unwrap().permissions().mode();
        fs::set_permissions(p, fs::Permissions::from_mode(mode | 0o020)).unwrap();
    }
    let out = fx.run(&["apply"]);
    if private {
        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(read(&fx.home_path(".config/app/x")), "x\n");
    } else {
        assert_eq!(out.code, 3, "{out:?}");
        assert!(
            out.stdout.contains("untrusted") && out.stdout.contains("chmod g-w"),
            "{out:?}"
        );
        assert!(!fx.home_path(".config/app/x").exists());
    }
}

/// A dry run predicts what the real run cannot write: a destination below
/// a directory the user cannot write fails in the plan, with the directory
/// named and the privilege hint, and the real run tries nothing there.
#[test]
fn unwritable_target_directory_fails_in_the_plan_and_the_dry_run() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        eprintln!("SKIP: root can write everywhere");
        return;
    }
    let fx = Fixture::new();
    fx.write(".ro/x", "x");
    fx.write(".ro/new/y", "y");
    fx.write(".ok", "ok");
    let ro = fx.home_path(".ro");
    fs::create_dir(&ro).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let out = fx.run(&["apply", "--dry-run"]);
    assert_eq!(out.code, 4, "{out:?}");
    let named = format!("directory {}:", ro.display());
    // `.ro` is a direct child of home and never folds; `.ro/new` folds.
    for src in ["<- .ro/x", "<- .ro/new (link)"] {
        let line = out.stdout.lines().find(|l| l.contains(src)).unwrap_or_default();
        assert!(line.contains("error") && line.contains(&named), "{out:?}");
        assert!(line.contains("privileges"), "{out:?}");
    }
    let out = fx.run(&["apply", "--on-conflict", "skip"]);
    assert_eq!(out.code, 4, "{out:?}");
    assert!(!out.stdout.contains("changed while"), "{out:?}");
    assert!(is_symlink(&fx.home_path(".ok")));
    assert_eq!(fs::read_dir(&ro).unwrap().count(), 0, "nothing tried in ~/.ro");
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
}

/// `apply` names a managed destination whose source was removed, with
/// the command that removes it, and removes nothing itself. The exit code
/// stays 0; the JSON output carries the same item.
#[test]
fn apply_reports_orphaned_destinations_and_keeps_them() {
    let fx = two();
    fx.ok(&["apply"]);
    fs::remove_file(fx.repo.join(".zshrc")).unwrap();
    let out = fx.ok(&["apply"]);
    let line = out.stdout.lines().find(|l| l.contains("~/.zshrc")).unwrap_or_default();
    assert!(line.contains("orphaned"), "{out:?}");
    assert!(
        line.contains("source removed; `rustow undeploy .zshrc` removes it"),
        "{out:?}"
    );
    assert!(is_symlink(&fx.home_path(".zshrc")));
    let out = fx.ok(&["apply", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out.stdout).expect("json");
    let items = v["items"].as_array().unwrap();
    let item = items.iter().find(|i| i["source"] == ".zshrc").expect("orphan item");
    assert_eq!(item["action"], "orphaned");
    assert!(item["detail"].as_str().unwrap().contains("`rustow undeploy .zshrc`"));
    fx.ok(&["undeploy", ".zshrc"]);
    assert!(!is_symlink(&fx.home_path(".zshrc")));
    assert!(
        is_symlink(&fx.home_path(".bashrc")),
        "the suggestion removes only the orphan"
    );
}

/// Only a foreign symlink that points nowhere is called broken.
#[test]
fn only_a_dangling_foreign_symlink_is_called_broken() {
    let fx = two();
    fx.write_home("other", "x\n");
    std::os::unix::fs::symlink("other", fx.home_path(".bashrc")).unwrap();
    std::os::unix::fs::symlink("gone", fx.home_path(".zshrc")).unwrap();
    let out = fx.run(&["apply", "--on-conflict", "skip"]);
    assert_eq!(out.code, 3, "{out:?}");
    let line = |dest| out.stdout.lines().find(|l| l.contains(dest)).unwrap_or_default();
    assert!(line("~/.zshrc").contains("broken symlink to gone"), "{out:?}");
    assert!(line("~/.bashrc").contains("not managed by rustow"), "{out:?}");
    assert!(!line("~/.bashrc").contains("broken"), "{out:?}");
    let status = fx.run(&["status"]);
    let row = status
        .stdout
        .lines()
        .find(|l| l.contains("~/.zshrc"))
        .unwrap_or_default();
    assert!(
        row.starts_with(" CONFLICT") && row.ends_with("(broken symlink to gone)"),
        "status gives the detail of apply: {status:?}"
    );
}

/// Only a decision that writes needs a writable directory: a link that is
/// already deployed stays clean after its directory becomes read-only.
#[test]
fn deployed_link_in_a_read_only_directory_stays_clean() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        eprintln!("SKIP: root can write everywhere");
        return;
    }
    let fx = Fixture::new();
    fx.write(".ro/x", "x");
    fx.ok(&["apply"]);
    let ro = fx.home_path(".ro");
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let out = fx.run(&["apply"]);
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("0 changed"), "{out:?}");
    assert_eq!(read(&fx.home_path(".ro/x")), "x");
}

/// Orphans follow the path arguments. A file source replaced by a
/// directory is still an orphan: only a fold record is known by its directory.
#[test]
fn orphans_follow_path_arguments_and_a_source_turned_directory() {
    let fx = two();
    fx.ok(&["apply"]);
    fs::remove_file(fx.repo.join(".zshrc")).unwrap();
    let out = fx.ok(&["apply", ".bashrc"]);
    assert!(!out.stdout.contains(".zshrc"), "not selected: {out:?}");
    fs::create_dir(fx.repo.join(".zshrc")).unwrap();
    let out = fx.ok(&["apply"]);
    let line = out.stdout.lines().find(|l| l.contains("~/.zshrc")).unwrap_or_default();
    assert!(line.contains("orphaned"), "{out:?}");
}

/// Names that differ only in case are two files on a case-sensitive
/// target and one file on a case-insensitive one (APFS by default). Linux
/// covers only the first branch; macOS CI covers the second.
#[test]
fn names_that_differ_only_in_case_collide_only_on_a_case_insensitive_target() {
    let fx = Fixture::new();
    fx.write("X", "upper\n");
    fx.write("x.tmpl", "lower\n");
    fs::write(fx.base.join("probe"), "").unwrap();
    let insensitive = fx.base.join("PROBE").exists();
    let out = fx.run(&["apply"]);
    if insensitive {
        assert_eq!(out.code, 3, "{out:?}");
        assert!(out.stdout.contains("same destination"), "{out:?}");
        assert!(!fx.home_path("x").exists());
    } else {
        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(read(&fx.home_path("X")), "upper\n");
        assert_eq!(read(&fx.home_path("x")), "lower\n");
    }
}

/// A link rustow recorded and the user then retargeted or replaced is
/// MODIFIED, not unmanaged; it is still never replaced without a policy.
#[test]
fn changed_managed_link_is_modified() {
    let fx = two();
    fx.ok(&["apply"]);
    fx.write_home("other", "x\n");
    fs::remove_file(fx.home_path(".bashrc")).unwrap();
    std::os::unix::fs::symlink("other", fx.home_path(".bashrc")).unwrap();
    fs::remove_file(fx.home_path(".zshrc")).unwrap();
    fx.write_home(".zshrc", "mine\n");

    let status = fx.run(&["status"]);
    let line = |out: &Out, dest: &str| {
        out.stdout
            .lines()
            .find(|l| l.contains(dest))
            .unwrap_or_default()
            .to_string()
    };
    assert!(line(&status, "~/.bashrc").contains("MODIFIED"), "{status:?}");
    assert!(line(&status, "~/.zshrc").contains("MODIFIED"), "{status:?}");

    let apply = fx.run(&["apply"]);
    assert_eq!(apply.code, 3, "{apply:?}");
    assert!(
        line(&apply, "~/.bashrc").contains("modified since rustow last applied"),
        "{apply:?}"
    );
    assert_eq!(link_text(&fx.home_path(".bashrc")), std::path::PathBuf::from("other"));
    assert_eq!(read(&fx.home_path(".zshrc")), "mine\n");
}

/// A target reached through a symlink gets the check of a symlinked
/// ancestor: a target directory that others can write stops the command,
/// so a copy never lands where another user can read or replace it.
#[test]
fn a_target_behind_a_symlink_to_a_world_writable_directory_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n[[files]]\nsource = \".cfg\"\n");
    fx.write(".cfg", "token\n");
    let open = fx.base.join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
    let target = fx.base.join("tt");
    std::os::unix::fs::symlink(&open, &target).unwrap();
    let out = fx.run(&["--target", target.to_str().unwrap(), "apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(
        out.stderr.contains("target") && out.stderr.contains("writable by others"),
        "{out:?}"
    );
    assert!(!open.join(".cfg").exists());
}

/// The walk sees an ACL on a directory that a symlink reaches: its mode
/// bits look safe, but another user can write into it.
#[cfg(target_os = "linux")]
#[test]
fn a_target_behind_a_symlink_to_a_directory_with_a_write_acl_is_refused() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n[[files]]\nsource = \".cfg\"\n");
    fx.write(".cfg", "token\n");
    let shared = fx.base.join("shared");
    fs::create_dir(&shared).unwrap();
    if let Err(e) = grant_write(&shared, 65534) {
        eprintln!("SKIP: no POSIX ACL on this filesystem: {e}");
        return;
    }
    let target = fx.base.join("tt");
    std::os::unix::fs::symlink(&shared, &target).unwrap();
    let out = fx.run(&["--target", target.to_str().unwrap(), "apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    let why = format!("symlink target is not safe: {} has an ACL", shared.display());
    assert!(out.stderr.contains(&why), "{out:?}");
    assert!(!shared.join(".cfg").exists());
}

/// Another user who can rename entries in a directory can swap the symlink
/// there between its owner check and its text. So the walk follows a
/// symlink only in a directory that passes the trust rule too.
#[test]
fn a_symlink_in_a_directory_that_others_can_write_is_not_followed() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("shared/app/rc", "r\n");
    let shared = fx.home_path("shared");
    let intended = fx.home_path("intended");
    fs::create_dir_all(&intended).unwrap();
    fs::create_dir(&shared).unwrap();
    std::os::unix::fs::symlink(&intended, shared.join("app")).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();

    let out = fx.run(&["apply"]);
    assert_ne!(out.code, 0, "{out:?}");
    let why = format!("symlink is not safe: {} is writable by others", shared.display());
    assert!(out.stdout.contains(&why) || out.stderr.contains(&why), "{out:?}");
    assert!(!intended.join("rc").exists());
}

/// A root-owned sticky directory such as /tmp stays accepted: the sticky
/// bit stops other users from renaming the user's symlink there.
#[test]
fn a_symlink_in_a_root_owned_sticky_directory_is_followed() {
    use std::os::unix::fs::MetadataExt;
    let tmp = std::env::temp_dir();
    let meta = fs::metadata(&tmp).unwrap();
    if meta.uid() != 0 || meta.mode() & 0o1000 == 0 {
        eprintln!("SKIP: {} is not a root-owned sticky directory", tmp.display());
        return;
    }
    let fx = Fixture::new();
    fx.write(".cfg", "c\n");
    let name = format!("rustow-test-{}", fx.base.file_name().unwrap().to_string_lossy());
    let link = tmp.join(name);
    std::os::unix::fs::symlink(&fx.home, &link).unwrap();
    let out = fx.run(&["--target", link.to_str().unwrap(), "apply"]);
    fs::remove_file(&link).unwrap();
    assert_eq!(out.code, 0, "{out:?}");
    assert!(is_symlink(&fx.home_path(".cfg")), "{out:?}");
}

/// A target that holds the state directory cannot deploy into it, also
/// with --force: a source there would replace rustow's own state file.
#[test]
fn a_destination_inside_the_state_directory_is_refused() {
    let fx = Fixture::new();
    fx.write(".bashrc", "b\n");
    fx.ok(&["apply"]);
    let state = fs::read_dir(fx.state.join("rustow"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap();
    let name = state.file_name().unwrap().to_str().unwrap();
    fx.write(&format!("state/rustow/{name}"), "{}\n");
    let out = fx.run(&["--target", fx.base.to_str().unwrap(), "apply", "--force"]);
    assert_eq!(out.code, 3, "{out:?}");
    let why = format!(
        "{} resolves inside the repository, its cache or the state directory",
        state.display()
    );
    assert!(out.stdout.contains(&why), "{out:?}");
    assert!(is_regular(&state));
    assert!(fx.state_json()["entries"].is_object(), "rustow's own state stays");
}

/// The state forgets a created directory that the user removed: an empty
/// directory that the user makes there later is not rustow's to remove.
#[test]
fn a_created_directory_that_the_user_removed_is_forgotten() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n[defaults]\nfold_directories = false\n");
    fx.write(".config/a/x", "x\n");
    fx.write(".bashrc", "b\n");
    fx.ok(&["apply"]);
    let created = |fx: &Fixture| fx.state_json()["created_dirs"].as_array().unwrap().clone();
    let dir = serde_json::json!(fx.home_path(".config/a"));
    assert!(created(&fx).contains(&dir), "{:?}", created(&fx));
    fs::remove_dir_all(fx.home_path(".config/a")).unwrap();
    fs::remove_dir_all(fx.repo.join(".config")).unwrap();
    fx.ok(&["apply"]);
    assert!(!created(&fx).contains(&dir), "{:?}", created(&fx));
    assert!(created(&fx).contains(&serde_json::json!(fx.home_path(".config"))));
}

/// Asking needs a person: without a terminal the option is an error before
/// any change, and the setting acts as `skip`, so a cron job still runs.
#[test]
fn ask_without_a_terminal_is_an_error_as_an_option_and_skips_as_a_setting() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    let usage = "--on-conflict ask needs a terminal; use skip, abort, backup or overwrite";
    for out in [
        fx.run(&["apply", "--on-conflict", "ask"]),
        fx.run_tty(&["apply", "--on-conflict", "ask", "--json"], "o\n"),
    ] {
        assert_eq!(out.code, 2, "{out:?}");
        assert!(out.stderr.contains(usage), "{out:?}");
        assert!(!fx.home_path(".zshrc").exists(), "nothing changed");
    }
    fx.write("rustow.toml", "version = 1\n[defaults]\non_conflict = \"ask\"\n");
    for out in [fx.run(&["apply"]), fx.run_tty(&["apply", "--json"], "o\n")] {
        assert_eq!(out.code, 3, "{out:?}");
        assert!(out.stdout.contains("skip") && !out.stderr.contains("[s]kip"), "{out:?}");
        assert!(is_symlink(&fx.home_path(".zshrc")));
        assert_eq!(read(&fx.home_path(".bashrc")), "mine\n");
    }
    // An option on the command line wins.
    fx.ok(&["apply", "--force"]);
    assert!(is_symlink(&fx.home_path(".bashrc")));
}

#[test]
fn the_conflict_setting_takes_only_skip_and_ask() {
    let fx = two();
    for (value, code) in [("overwrite", 2), ("backup", 2), ("abort", 2), ("skip", 0), ("ask", 0)] {
        fx.write(
            "rustow.toml",
            &format!("version = 1\n[defaults]\non_conflict = \"{value}\"\n"),
        );
        let out = fx.run(&["status"]);
        // `status` finds missing files; only a configuration error is 2.
        assert_eq!(out.code == 2, code == 2, "{value}: {out:?}");
        if code == 2 {
            let want = "key defaults.on_conflict: unknown variant, expected `skip` or `ask`";
            assert!(out.stderr.contains(want), "{out:?}");
        }
    }
}

#[test]
fn a_dry_run_with_ask_shows_the_conflicts_and_asks_nothing() {
    let fx = two();
    fx.write_home(".bashrc", "mine\n");
    for out in [
        fx.run_tty(&["apply", "-n", "--on-conflict", "ask"], "o\n"),
        fx.run(&["apply", "-n", "--on-conflict", "ask"]),
    ] {
        assert_eq!(out.code, 3, "{out:?}");
        assert!(
            out.stdout.contains("skip ~/.bashrc") && out.stdout.contains("dry run"),
            "{out:?}"
        );
        assert!(!out.stderr.contains("[s]kip"), "{out:?}");
    }
    assert!(!fx.home_path(".zshrc").exists());
}

/// `.a`, `.b` and `.c` in the repository and, with other content, in HOME.
fn three() -> Fixture {
    let fx = Fixture::new();
    for name in [".a", ".b", ".c"] {
        fx.write(name, "repo\n");
        fx.write_home(name, "mine\n");
    }
    fx.write(".new", "new\n");
    fx
}

const ASK: [&str; 3] = ["apply", "--on-conflict", "ask"];

/// Which of `.a`, `.b` and `.c` rustow replaced.
fn replaced(fx: &Fixture) -> [bool; 3] {
    [".a", ".b", ".c"].map(|f| is_symlink(&fx.home_path(f)))
}

fn backups(fx: &Fixture) -> usize {
    let dir = fx.state.join("rustow/backups");
    if dir.exists() { walk(&dir).len() } else { 0 }
}

#[test]
fn ask_gives_each_conflict_its_own_answer() {
    let fx = three();
    let out = fx.run_tty(&ASK, "s\nb\no\n");
    assert_eq!(out.code, 3, "one was skipped: {out:?}");
    let question = "conflict 1 of 3: ~/.a  <- .a (link): existing destination is not managed by rustow\n\
                    [s]kip, [b]ackup, [o]verwrite, [d]iff, [q]uit? (S, B, O: also for all others) [s] ";
    assert!(out.stderr.contains(question), "{out:?}");
    assert!(out.stderr.contains("conflict 3 of 3: ~/.c"), "{out:?}");
    assert_eq!(replaced(&fx), [false, true, true]);
    assert_eq!(backups(&fx), 1);
    assert!(is_symlink(&fx.home_path(".new")));
    assert!(
        out.stdout.contains("skip ~/.a") && out.stdout.contains("replace ~/.b"),
        "{out:?}"
    );
}

#[test]
fn a_capital_answer_holds_for_all_others() {
    let fx = three();
    let out = fx.run_tty(&ASK, "B\n");
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(replaced(&fx), [true, true, true]);
    assert_eq!(backups(&fx), 3);
    let fx = three();
    let out = fx.run_tty(&ASK, "o\nS\n");
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(replaced(&fx), [true, false, false]);
    assert!(!out.stderr.contains("conflict 3 of 3"), "{out:?}");
}

/// Quitting leaves everything as it was, also what got an answer before.
#[test]
fn quitting_changes_nothing() {
    for input in ["o\nq\n", "o\n\u{4}"] {
        let fx = three();
        let out = fx.run_tty(&ASK, input);
        assert_eq!(out.code, 3, "{input:?}: {out:?}");
        assert!(out.stderr.contains("cancelled, nothing changed"), "{out:?}");
        assert_eq!(replaced(&fx), [false, false, false]);
        assert!(!is_symlink(&fx.home_path(".new")));
        assert_eq!(fx.state_json(), serde_json::Value::Null);
    }
    let fx = three();
    let out = fx.run_prompt(&ASK, "[s] ", |child| {
        use rustix::process::{Pid, Signal, kill_process};
        kill_process(Pid::from_child(child), Signal::INT).unwrap();
        String::new()
    });
    assert_eq!(out.code, 130, "{out:?}");
    assert_eq!(replaced(&fx), [false, false, false]);
    assert!(!is_symlink(&fx.home_path(".new")));
}

/// File content can be private: it shows only after `d`.
#[test]
fn the_diff_shows_only_on_request_and_other_input_asks_again() {
    let fx = Fixture::new();
    fx.write(".a.tmpl", "repo text\n");
    fx.write_home(".a", "S3CRET\n");
    fx.write(
        "rustow.toml",
        "version = 1\n[[template_rules]]\nsource = \".a.tmpl\"\nmode = \"0644\"\n",
    );
    let out = fx.run_tty(&ASK, "what\n\n");
    assert_eq!(out.code, 3, "{out:?}");
    assert_eq!(out.stderr.matches("[q]uit?").count(), 2, "{out:?}");
    assert!(
        !out.stderr.contains("S3CRET") && !out.stdout.contains("S3CRET"),
        "{out:?}"
    );
    let out = fx.run_tty(&ASK, "d\no\n");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stderr.contains("-S3CRET") && out.stderr.contains("+repo text"),
        "{out:?}"
    );
    assert!(!out.stdout.contains("S3CRET"), "{out:?}");
    assert_eq!(read(&fx.home_path(".a")), "repo text\n");
}

#[test]
fn ask_is_silent_without_a_conflict_that_it_can_resolve() {
    let fx = two();
    fs::create_dir_all(fx.home_path(".bashrc/keep")).unwrap();
    let out = fx.run_tty(&ASK, "o\n");
    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        !out.stderr.contains("[q]uit") && out.stdout.contains("a directory is in the way"),
        "{out:?}"
    );
    assert!(fx.home_path(".bashrc/keep").is_dir());
    assert!(is_symlink(&fx.home_path(".zshrc")));
}

#[test]
fn the_setting_asks_on_a_terminal_and_import_does_not() {
    let fx = three();
    fx.write("rustow.toml", "version = 1\n[defaults]\non_conflict = \"ask\"\n");
    let file = fx.write_home(".imported", "i\n");
    let out = fx.run_tty(&["import", file.to_str().unwrap()], "");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(!out.stderr.contains("[q]uit") && is_symlink(&file), "{out:?}");
    let out = fx.run_tty(&[], "O\n");
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(replaced(&fx), [true, true, true]);
    assert_eq!(backups(&fx), 0);
}

/// The answer is about the file that the question showed.
#[test]
fn a_file_that_changes_while_rustow_asks_is_not_lost() {
    let fx = three();
    let out = fx.run_prompt(&ASK, "[s] ", |_| {
        fx.write_home(".a", "edited meanwhile\n");
        "O\n".into()
    });
    assert_eq!(out.code, 4, "{out:?}");
    assert_eq!(read(&fx.home_path(".a")), "edited meanwhile\n");
    assert_eq!(replaced(&fx), [false, true, true]);
}

/// An edited cache entry: the question names the cache entry, not the link.
#[test]
fn ask_names_a_conflict_of_the_cache_entry() {
    let fx = Fixture::new();
    fx.write(".t.tmpl", "one\n");
    fx.ok(&["apply"]);
    fs::write(fs::canonicalize(fx.home_path(".t")).unwrap(), "edited\n").unwrap();
    fx.write(".t.tmpl", "two\n");
    let out = fx.run_tty(&ASK, "d\nb\n");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stderr
            .contains("conflict 1 of 1: ~/.t  <- .t.tmpl (template+link): cache entry: "),
        "{out:?}"
    );
    assert_eq!(read(&fx.home_path(".t")), "two\n");
    assert_eq!(backups(&fx), 1);
}

#[test]
fn a_name_in_a_question_cannot_control_the_terminal() {
    let fx = Fixture::new();
    fx.write("\x1b[2Jx", "repo\n");
    fx.write_home("\x1b[2Jx", "mine\n");
    let out = fx.run_tty(&ASK, "d\ns\n");
    assert_eq!(out.code, 3, "{out:?}");
    assert!(
        out.stderr.contains(r"~/\x1b[2Jx") && !out.stderr.contains('\x1b'),
        "{out:?}"
    );
}

/// The answer holds for the destination and for its cache entry, so the
/// question names both when both were changed.
#[test]
fn a_question_names_a_second_conflict_on_the_cache_entry() {
    let fx = Fixture::new();
    fx.write(".t.tmpl", "one\n");
    fx.ok(&["apply"]);
    let cache = fs::canonicalize(fx.home_path(".t")).unwrap();
    fs::write(&cache, "cache edit\n").unwrap();
    fs::remove_file(fx.home_path(".t")).unwrap();
    fx.write_home(".t", "own file\n");
    fx.write(".t.tmpl", "two\n");
    let out = fx.run_tty(&ASK, "d\nb\n");
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stderr.contains(
            "destination was modified since rustow last applied it; \
             also the cache entry: destination was modified since rustow last applied it\n"
        ),
        "{out:?}"
    );
    for part in [
        "--- a/~/.t\n+++ b/~/.t\n@@ -1 +1 @@\n-own file\n+two\n",
        "--- a/~/.t (cache entry)\n+++ b/~/.t (cache entry)\n@@ -1 +1 @@\n-cache edit\n+two\n",
    ] {
        assert!(out.stderr.contains(part), "{part:?} in {out:?}");
    }
    assert_eq!(read(&fx.home_path(".t")), "two\n");
    let mut saved: Vec<String> = walk(&fx.state.join("rustow/backups")).iter().map(|f| read(f)).collect();
    saved.sort();
    assert_eq!(saved, ["cache edit\n", "own file\n"]);
}

/// Ctrl-D after a letter ends the line without Enter: that is no answer.
#[test]
fn an_answer_without_enter_changes_nothing() {
    for input in ["O\u{4}\u{4}", "o\u{4}\u{4}", "b\u{4}\u{4}"] {
        let fx = three();
        let out = fx.run_tty(&ASK, input);
        assert_eq!(out.code, 3, "{input:?}: {out:?}");
        assert!(out.stderr.contains("cancelled, nothing changed"), "{out:?}");
        assert_eq!(replaced(&fx), [false, false, false]);
    }
}

/// Ctrl-C while rustow plans stops the run: it asks nothing more. The fake
/// gpg sends the signal, because rustow decrypts while it plans.
#[test]
fn a_signal_before_the_questions_stops_the_run() {
    use std::os::unix::fs::PermissionsExt;
    let fx = three();
    fx.write(".s.gpg", "not really encrypted\n");
    let gpg_home = fx.home_path(".gnupg");
    fs::create_dir(&gpg_home).unwrap();
    fs::set_permissions(&gpg_home, fs::Permissions::from_mode(0o700)).unwrap();
    let gpg = write_file(
        &fx.base.join("bin/gpg"),
        "#!/bin/sh\nkill -INT $PPID\nsleep 0.3\nexit 2\n",
    );
    fs::set_permissions(&gpg, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", gpg.parent().unwrap().display());
    let out = fx.run_tty_env(&ASK, "O\n", &[("PATH", &path)]);
    assert_eq!(out.code, 4, "{out:?}");
    assert!(!out.stderr.contains("[q]uit"), "{out:?}");
    assert!(out.stdout.contains("interrupted before"), "{out:?}");
    assert_eq!(replaced(&fx), [false, false, false]);
}

/// `--backup` saves a cache entry that the user edited. It saves no entry that
/// only follows its source, and `--force` saves none.
#[test]
fn only_an_edited_cache_entry_gets_a_backup() {
    let fx = Fixture::new();
    fx.write(".t.tmpl", "one\n");
    fx.ok(&["apply"]);
    fx.write(".t.tmpl", "two\n");
    fx.ok(&["apply", "--backup"]);
    assert_eq!(read(&fx.home_path(".t")), "two\n");
    let backups = fx.state.join("rustow/backups");
    assert!(!backups.exists(), "a normal update needs no backup");

    fs::write(fx.home_path(".t"), "edit 1\n").unwrap(); // Through the link, into the cache.
    fx.ok(&["apply", "--force"]);
    assert_eq!(read(&fx.home_path(".t")), "two\n");
    assert!(!backups.exists(), "--force saves nothing");

    fs::write(fx.home_path(".t"), "edit 2\n").unwrap();
    fx.ok(&["apply", "--backup"]);
    let saved: Vec<String> = walk(&backups).iter().map(|f| read(f)).collect();
    assert_eq!(saved, ["edit 2\n"]);
}

/// `abort` stops only a run with a conflict or an error.
#[test]
fn abort_without_a_conflict_deploys() {
    let fx = Fixture::new();
    fx.write(".a", "repo a\n");
    fx.ok(&["apply", "--on-conflict", "abort"]);
    assert_eq!(read(&fx.home_path(".a")), "repo a\n");
}
