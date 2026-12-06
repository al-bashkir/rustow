//! Folding by default, never directly under home, and `[[file_rules]]`.

mod common;

use common::*;
use std::fs;

fn is_dir(path: &std::path::Path) -> bool {
    fs::symlink_metadata(path).unwrap().is_dir()
}

#[test]
fn default_folds_below_top_level_but_never_a_direct_child_of_home() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".config/nvim/init.lua", "i\n");
    fx.write(".ssh/config", "c\n");
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".config")), ".config is top-level");
    assert!(is_symlink(&fx.home_path(".config/nvim")), "folded one level down");
    assert!(is_dir(&fx.home_path(".ssh")), ".ssh is top-level");
    assert!(is_symlink(&fx.home_path(".ssh/config")));
}

#[test]
fn a_new_fold_drops_the_records_below_it() {
    let fx = Fixture::new();
    fx.write(".config/app/conf", "a\n");
    fx.write(".config/app/other", "b\n");
    fx.ok(&["apply"]);
    let app = fx.home_path(".config/app");
    fs::remove_file(&app).unwrap();
    fs::create_dir(&app).unwrap();
    fx.ok(&["apply"]);
    assert!(
        is_symlink(&app.join("conf")),
        "the files link inside the real directory"
    );
    fs::remove_dir_all(&app).unwrap();
    fx.ok(&["apply"]);
    assert!(is_symlink(&app), "folded again");
    let entries = fx.state_json()["entries"].as_object().unwrap().clone();
    let keys: Vec<&String> = entries.keys().collect();
    assert_eq!(keys, [&app.display().to_string()], "{keys:?}");
    let out = fx.ok(&["undeploy", "-y"]);
    assert!(!out.stdout.contains("forget"), "{out:?}");
}

#[test]
fn file_rule_keeps_its_directories_unfolded_and_a_sibling_subdir_folds() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[[file_rules]]\nsource = \".config/a/b.txt\"\nfold_directories = false\n",
    );
    fx.write(".config/a/b.txt", "1\n");
    fx.write(".config/a/c/b.txt", "2\n");
    fs::create_dir_all(fx.home_path(".config")).unwrap();
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".config/a")));
    assert!(is_symlink(&fx.home_path(".config/a/b.txt")));
    assert!(is_symlink(&fx.home_path(".config/a/c")));
}

#[test]
fn directory_rule_false_with_deeper_rule_true() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[[file_rules]]\nsource = \".config/nvim\"\nfold_directories = false\n\
         [[file_rules]]\nsource = \".config/nvim/lua\"\nfold_directories = true\n",
    );
    fx.write(".config/nvim/init.lua", "i\n");
    fx.write(".config/nvim/lua/x.lua", "x\n");
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".config/nvim")));
    assert!(is_symlink(&fx.home_path(".config/nvim/init.lua")));
    assert!(is_symlink(&fx.home_path(".config/nvim/lua")));
}

#[test]
fn rules_can_fold_a_directory_when_the_default_is_false() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[defaults]\nfold_directories = false\n\
         [[file_rules]]\nsource = \".config/nvim\"\nfold_directories = true\n",
    );
    fx.write(".config/nvim/init.lua", "i\n");
    fx.write(".config/git/config", "g\n");
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".config/nvim")));
    assert!(is_dir(&fx.home_path(".config/git")), "no rule: default false");
}

#[test]
fn new_false_rule_unfolds_an_existing_fold() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".config/nvim/init.lua", "i\n");
    fx.write(".config/nvim/lua/x.lua", "x\n");
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".config/nvim")));
    fx.write(
        "rustow.toml",
        "version = 1\n[[file_rules]]\nsource = \".config/nvim/init.lua\"\nfold_directories = false\n",
    );
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".config/nvim")));
    assert!(is_symlink(&fx.home_path(".config/nvim/init.lua")));
    // The unfold gives every source its own link; `lua` exists from then on, so it never folds.
    assert!(is_symlink(&fx.home_path(".config/nvim/lua/x.lua")));
}

/// A fold of a direct child of home, recorded by an older rustow, no
/// longer qualifies: the next apply unfolds it.
#[test]
fn recorded_top_level_fold_is_unfolded_on_upgrade() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".vim/pack/x", "x\n");
    fs::create_dir_all(fx.home_path(".vim")).unwrap();
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".vim/pack")));

    // Turn the recorded `.vim/pack` fold into a `.vim` fold.
    let state_file = walkdir::WalkDir::new(&fx.state)
        .into_iter()
        .map(|e| e.unwrap().into_path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .expect("state file");
    let mut state: serde_json::Value = serde_json::from_str(&read(&state_file)).unwrap();
    let entries = state["entries"].as_object_mut().unwrap();
    let old_key = fx.home_path(".vim/pack").display().to_string();
    let mut record = entries.remove(&old_key).expect("recorded fold");
    let target = fx.repo.join(".vim");
    record["source"] = ".vim".into();
    record["link_target"] = target.display().to_string().into();
    entries.insert(fx.home_path(".vim").display().to_string(), record);
    fs::write(&state_file, serde_json::to_string(&state).unwrap()).unwrap();
    fs::remove_file(fx.home_path(".vim/pack")).unwrap();
    fs::remove_dir(fx.home_path(".vim")).unwrap();
    std::os::unix::fs::symlink(&target, fx.home_path(".vim")).unwrap();

    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".vim")), "unfolded");
    assert!(is_symlink(&fx.home_path(".vim/pack/x")));
    assert_eq!(read(&fx.home_path(".vim/pack/x")), "x\n");
}

#[test]
fn file_rule_warning_prints_but_status_has_no_row() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[[file_rules]]\nsource = \"gone\"\nfold_directories = false\n",
    );
    fx.write(".bashrc", "b\n");
    let warning = "warning: gone: rustow.toml [[file_rules]] entry does not exist";
    let out = fx.ok(&["apply"]);
    assert!(out.stderr.contains(warning), "{out:?}");
    let json = fx.ok(&["apply", "--json"]);
    assert!(json.stdout.contains("[[file_rules]] entry does not exist"), "{json:?}");
    assert!(fx.ok(&["check"]).stderr.contains(warning));
    let st = fx.run(&["status", "-v"]);
    assert_eq!(st.code, 0, "{st:?}");
    assert!(!st.stdout.contains("SKIPPED"), "{st:?}");
}

/// `~/.local/share`, `~/.local/state` and the like hold keyrings, shell
/// history and editor state: like a direct child of home, they never fold.
#[test]
fn a_direct_child_of_local_never_folds() {
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".local/share/fonts/x.ttf", "f\n");
    fx.write(".local/bin/tool", "t\n");
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".local")));
    assert!(is_dir(&fx.home_path(".local/share")), ".local/share never folds");
    assert!(is_dir(&fx.home_path(".local/bin")), ".local/bin never folds");
    assert!(is_symlink(&fx.home_path(".local/bin/tool")));
    assert!(
        is_symlink(&fx.home_path(".local/share/fonts")),
        "one level deeper folds"
    );
}

#[test]
fn a_rule_cannot_fold_a_direct_child_of_local() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[[file_rules]]\nsource = \".local/bin\"\nfold_directories = true\n",
    );
    fx.write(".local/bin/tool", "t\n");
    fx.ok(&["apply"]);
    assert!(is_dir(&fx.home_path(".local/bin")));
}

/// A folded link exposes every entry below the directory. An entry that
/// another user can change is refused, as it is for a link to one file.
#[test]
fn a_directory_with_an_entry_that_others_can_write_does_not_fold() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    let conf = fx.write(".config/app/conf", "c\n");
    fx.write(".config/app/sub/plugin", "p\n");
    let sub = fx.repo.join(".config/app/sub");
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o666)).unwrap();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o777)).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(!is_symlink(&fx.home_path(".config/app")), "no folded link: {out:?}");
    for path in [&conf, &sub] {
        let why = format!("{} is writable by others", path.display());
        assert!(out.stdout.contains(&why), "{out:?}");
    }
}

/// The same for a recorded fold when an entry below it becomes writable
/// by others later.
#[test]
fn a_recorded_fold_with_an_entry_that_others_can_write_is_a_conflict() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    let conf = fx.write(".config/app/conf", "c\n");
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".config/app")));
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o666)).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 3, "{out:?}");
    let why = format!("{} is writable by others", conf.display());
    assert!(out.stdout.contains(&why), "{out:?}");
}

/// A name that is not UTF-8 has no exact path in the plan, so no fold may
/// cover it, also when it is an empty directory that others can write. A
/// recorded fold stops too, and the directory is not a stray.
#[test]
fn a_directory_whose_name_is_not_utf8_does_not_fold() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".config/app/conf", "c\n");
    fx.write(".config/other/conf", "c\n");
    let bad = std::ffi::OsStr::from_bytes(b"\xff");
    let make = |app: &str| {
        let dir = fx.repo.join(app).join(bad);
        fs::create_dir(&dir).map(|()| fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap())
    };
    // A recorded fold first.
    fx.ok(&["apply", ".config/other"]);
    assert!(is_symlink(&fx.home_path(".config/other")));
    if let Err(e) = make(".config/other") {
        // APFS (macOS) refuses such names.
        assert_eq!(e.raw_os_error(), Some(nix::libc::EILSEQ), "{e}");
        eprintln!("SKIP: the file system refuses names that are not UTF-8");
        return;
    }
    let recorded = fx.run(&["apply", ".config/other"]);
    assert!(is_dir(&fx.home_path(".config/other")), "unfolded: {recorded:?}");
    assert!(is_symlink(&fx.home_path(".config/other/conf")), "{recorded:?}");

    make(".config/app").unwrap();
    let out = fx.run(&["apply", ".config/app"]);
    assert!(is_dir(&fx.home_path(".config/app")), "no folded link: {out:?}");
    assert!(is_symlink(&fx.home_path(".config/app/conf")), "{out:?}");
}
