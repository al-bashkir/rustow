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

/// Every path below HOME (the repository too) with its kind, mode and content.
fn listing(fx: &Fixture) -> Vec<String> {
    walkdir::WalkDir::new(&fx.home)
        .sort_by_file_name()
        .into_iter()
        .map(|e| {
            let path = e.unwrap().into_path();
            let what = match () {
                _ if is_symlink(&path) => format!("-> {}", link_text(&path).display()),
                _ if is_regular(&path) => format!("{:?}", fs::read(&path).map_err(|e| e.kind())),
                _ => "other".into(),
            };
            format!("{} {:o} {what}", path.display(), mode(&path))
        })
        .collect()
}

/// `import <args>` fails with `code` and `text` on stderr, and changes nothing.
fn refused(fx: &Fixture, args: &[&str], code: i32, text: &str) -> Out {
    let before = listing(fx);
    let out = fx.run(&[&["import"], args].concat());
    assert_eq!(out.code, code, "{args:?}: {out:?}");
    assert!(out.stderr.contains(text), "{args:?}: {out:?}");
    assert_eq!(listing(fx), before, "{args:?}: {out:?}");
    out
}

struct Refusal {
    config: &'static str,
    setup: fn(&Fixture),
    path: &'static str,
    code: i32,
    text: &'static str,
}

const PLAIN: Refusal = Refusal {
    config: "",
    setup: |_| {},
    path: "x",
    code: 2,
    text: "",
};

/// The good file comes first: one refused path stops the whole run.
#[test]
fn each_refused_path_changes_nothing() {
    let here = std::env::consts::OS;
    let ignored_here = format!("[[global_rules]]\nos = \"{here}\"\nignore = [\"/x\"]\n");
    let home_file: fn(&Fixture) = |fx| drop(fx.write_home("x", "x\n"));
    let rows = [
        Refusal {
            text: "No such file",
            ..PLAIN
        },
        Refusal {
            setup: |fx| fs::create_dir(fx.home_path("x")).unwrap(),
            text: "is not a regular file",
            ..PLAIN
        },
        Refusal {
            setup: |fx| symlink("ok", fx.home_path("x")).unwrap(),
            text: "is a symlink",
            ..PLAIN
        },
        Refusal {
            setup: |fx| nix::unistd::mkfifo(&fx.home_path("x"), nix::sys::stat::Mode::S_IRWXU).unwrap(),
            text: "is not a regular file",
            ..PLAIN
        },
        Refusal {
            setup: |fx| set_mode(&fx.write_home("x", "x\n"), 0o4755),
            text: "setuid, setgid or sticky",
            ..PLAIN
        },
        Refusal {
            path: "dotfiles/rustow.toml",
            text: "is inside the repository",
            ..PLAIN
        },
        Refusal {
            setup: |fx| {
                fx.write(".rustowignore", "*.bak\n");
                fx.write_home("notes.bak", "n\n");
            },
            path: "notes.bak",
            text: "is ignored by .rustowignore",
            ..PLAIN
        },
        Refusal {
            setup: |fx| drop(fx.write_home("rustow.toml", "x\n")),
            path: "rustow.toml",
            text: "is reserved",
            ..PLAIN
        },
        Refusal {
            setup: |fx| drop(fx.write_home("a.age", "x\n")),
            path: "a.age",
            text: "would not deploy back to",
            ..PLAIN
        },
        Refusal {
            setup: |fx| drop(fx.write_home("a.gpg", "x\n")),
            path: "a.gpg",
            text: "would not deploy back to",
            ..PLAIN
        },
        Refusal {
            setup: |fx| drop(fx.write_home("a.tmpl", "x\n")),
            path: "a.tmpl",
            text: "would not deploy back to",
            ..PLAIN
        },
        Refusal {
            setup: |fx| drop(fx.write_home("rustowroot/etc/x", "x\n")),
            path: "rustowroot/etc/x",
            text: "would not deploy back to",
            ..PLAIN
        },
        Refusal {
            config: "[[file_rules]]\nsource = \"x\"\ndestination = \"y\"\n",
            setup: home_file,
            text: "would not deploy back to",
            ..PLAIN
        },
        Refusal {
            config: "[[files]]\nsource = \"x\"\n",
            setup: home_file,
            text: "rustow.toml deploys it as copy",
            ..PLAIN
        },
        Refusal {
            setup: |fx| {
                fs::create_dir(fx.home_path("other")).unwrap();
                symlink("../other", fx.repo.join("p")).unwrap();
                fx.write_home("p/x", "x\n");
            },
            path: "p/x",
            text: "is a symbolic link",
            ..PLAIN
        },
        Refusal {
            setup: |fx| {
                fx.write("p", "file\n");
                fx.write_home("p/x", "x\n");
            },
            path: "p/x",
            text: "is a file, not a directory",
            ..PLAIN
        },
        Refusal {
            setup: |fx| {
                fx.write("x", "other\n");
                fx.write_home("x", "x\n");
            },
            code: 3,
            text: "already exists with other content",
            ..PLAIN
        },
        Refusal {
            setup: |fx| {
                fx.write("x.tmpl", "x\n");
                fx.write_home("x", "x\n");
            },
            code: 3,
            text: "map to the same destination",
            ..PLAIN
        },
    ];
    for r in rows {
        let fx = repo(r.config);
        fx.write_home("ok", "ok\n");
        (r.setup)(&fx);
        refused(&fx, &["ok", r.path], r.code, r.text);
    }
    let fx = repo(&ignored_here);
    fx.write_home("x", "x\n");
    refused(&fx, &["x"], 2, "is ignored by [[global_rules]] #1");
}

#[test]
fn a_file_that_you_cannot_read_is_refused() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("SKIP: root reads every file");
        return;
    }
    let fx = repo("");
    set_mode(&fx.write_home("x", "x\n"), 0);
    refused(&fx, &["x"], 2, "Permission denied");
}

#[test]
fn a_file_in_a_folded_directory_is_already_in_the_repository() {
    let fx = repo("");
    fx.write(".config/app/a", "a\n");
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".config/app")));
    refused(&fx, &[".config/app/a"], 2, "is inside the repository");
}

#[test]
fn an_edited_file_over_the_link_is_a_conflict() {
    let fx = repo("");
    let original = fx.write_home(".bashrc", "b\n");
    fx.ok(&["import", ".bashrc"]);
    fs::remove_file(&original).unwrap();
    fs::write(&original, "edited\n").unwrap();
    refused(&fx, &[".bashrc"], 3, "already exists with other content");
}

#[test]
fn dot_dot_after_a_symlink_is_refused() {
    let fx = repo("");
    write_file(&fx.base.join("disk/x"), "disk\n");
    fs::create_dir(fx.base.join("disk/sub")).unwrap();
    symlink(fx.base.join("disk/sub"), fx.home_path("l")).unwrap();
    fx.write_home("x", "home\n");
    refused(&fx, &["l/../x"], 2, "without '..'");
}

#[test]
fn a_state_file_of_rustow_is_refused() {
    let fx = repo("");
    let state = fx.home_path("state");
    write_file(&state.join("rustow/x"), "x\n");
    let env = [("XDG_STATE_HOME", state.to_str().unwrap())];
    let out = fx.run_env(&["import", "state/rustow/x"], &env);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("the state directory of rustow"), "{out:?}");
}
