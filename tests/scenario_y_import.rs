//! `rustow import` puts an existing file into the repository and replaces
//! the original with the deployed result, from any working directory.

mod common;

use common::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

/// A repository with `config`; the working directory is HOME, outside it.
fn repo(config: &str) -> Fixture {
    let mut fx = Fixture::new();
    fx.write("rustow.toml", &format!("version = 1\n{config}"));
    fx.cwd = fx.home.clone();
    fx
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_home_file_becomes_a_link_from_any_directory() {
    let mut fx = repo("");
    let original = fx.write_home(".config/nvim/init.lua", "a\n");
    set_mode(&original, 0o664);
    fx.cwd = fx.home_path(".config/nvim");
    let out = fx.ok(&["import", "init.lua"]);
    let line = "import ~/.config/nvim/init.lua  <- .config/nvim/init.lua (link): original replaced by a link";
    assert!(out.stdout.contains(line), "{out:?}");
    let source = fx.repo.join(".config/nvim/init.lua");
    assert_eq!((read(&source).as_str(), mode(&source)), ("a\n", 0o644));
    assert_eq!(mode(source.parent().unwrap()), 0o755);
    assert!(is_symlink(&original));
    assert_eq!(original.canonicalize().unwrap(), source);
    fx.ok(&["status"]);
}

#[test]
fn a_second_import_changes_nothing() {
    let fx = repo("");
    fx.write_home(".bashrc", "b\n");
    fx.ok(&["import", ".bashrc"]);
    let out = fx.ok(&["import", ".bashrc", "-v"]);
    assert!(out.stdout.contains("already imported"), "{out:?}");
    assert!(out.stdout.contains("0 changed, 1 unchanged"), "{out:?}");
}

#[test]
fn several_files_import_once_each() {
    let fx = repo("");
    fx.write_home(".config/My App/x y.json", "{}\n");
    fx.write_home(".empty", "");
    let out = fx.ok(&["import", ".config/My App/x y.json", ".empty", "./.empty"]);
    assert!(out.stdout.contains("2 changed"), "{out:?}");
    assert!(is_symlink(&fx.home_path(".config/My App/x y.json")));
    assert_eq!(read(&fx.repo.join(".empty")), "");
}

#[test]
fn a_dry_run_writes_nothing() {
    let fx = repo("");
    let original = fx.write_home(".bashrc", "b\n");
    let out = fx.ok(&["import", "-n", ".bashrc"]);
    assert!(out.stdout.contains("import ~/.bashrc  <- .bashrc (link)"), "{out:?}");
    assert!(out.stdout.contains("dry run, nothing written: 1 to change"), "{out:?}");
    assert!(is_regular(&original) && !fx.repo.join(".bashrc").exists());
    assert!(fx.state_json().is_null());
}

#[test]
fn json_has_the_shape_of_apply() {
    let fx = repo("");
    let original = fx.write_home(".bashrc", "b\n");
    let out = fx.ok(&["import", "--json", ".bashrc"]);
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(v["items"][0]["action"], "import");
    assert_eq!(v["items"][0]["source"], ".bashrc");
    assert_eq!(v["items"][0]["dest"], original.to_str().unwrap());
    assert_eq!(v["summary"]["changed"], 1);
}

#[test]
fn a_path_through_a_symlinked_home_maps_to_the_target() {
    let fx = repo("");
    let link = fx.base.join("home-link");
    symlink(&fx.home, &link).unwrap();
    fx.write_home(".bashrc", "b\n");
    let arg = link.join(".bashrc");
    let out = fx.run_env(&["import", arg.to_str().unwrap()], &[("HOME", link.to_str().unwrap())]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(fx.repo.join(".bashrc").is_file());
}

#[test]
fn a_path_through_a_symlinked_config_directory_keeps_that_symlink() {
    let fx = repo("");
    write_file(&fx.base.join("disk/app/x"), "x\n");
    symlink(fx.base.join("disk"), fx.home_path(".config")).unwrap();
    fx.ok(&["import", ".config/app/x"]);
    assert!(fx.repo.join(".config/app/x").is_file());
    assert!(is_symlink(&fx.home_path(".config")));
    assert!(is_symlink(&fx.base.join("disk/app/x")));
}

#[test]
fn a_failed_replacement_keeps_the_original_and_a_second_run_finishes() {
    let fx = repo("");
    let original = fx.write_home("dir/x", "x\n");
    set_mode(original.parent().unwrap(), 0o555);
    let out = fx.run(&["import", "dir/x"]);
    set_mode(original.parent().unwrap(), 0o755);
    assert_eq!(out.code, 4, "{out:?}");
    assert!(
        out.stdout.contains("the repository copy stays; run the import again"),
        "{out:?}"
    );
    assert!(is_regular(&original) && fx.repo.join("dir/x").is_file());
    fx.ok(&["import", "dir/x"]);
    assert!(is_symlink(&original));
}

#[test]
fn a_shared_umask_still_gives_a_trusted_source() {
    let fx = repo("");
    fx.write_home("d/x", "x\n");
    let out = fx.run_umask(nix::sys::stat::Mode::from_bits_truncate(0o002), &["import", "d/x"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(mode(&fx.repo.join("d")), 0o755);
}
