//! `rustow import` puts an existing file into the repository and replaces
//! the original with the deployed result, from any working directory.

mod common;

use common::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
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
    assert!(
        out.stdout.contains("<- .bashrc (link): original replaced by a link"),
        "{out:?}"
    );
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
            setup: |fx| drop(fx.write_home("rustowroot", "x\n")),
            path: "rustowroot",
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
            text: "is registered as a copy",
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

/// The registrations of the state file: `files` (copies) or `links`.
fn registered(fx: &Fixture, list: &str) -> Vec<String> {
    let paths = fx.state_json()[list].as_array().cloned().unwrap_or_default();
    paths.iter().map(|p| p.as_str().unwrap().to_owned()).collect()
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().ino()
}

#[test]
fn a_copy_leaves_the_original_in_place() {
    let fx = repo("");
    let original = fx.write_home("app.json", "{}\n");
    set_mode(&original, 0o640);
    let before = inode(&original);
    let out = fx.ok(&["import", "--copy", "app.json"]);
    assert!(out.stdout.contains("(copy): original left in place"), "{out:?}");
    assert_eq!((inode(&original), mode(&original)), (before, 0o640));
    assert_eq!(registered(&fx, "files"), ["app.json"]);
    assert!(
        out.stderr
            .contains("app.json: a copy is registered on this machine only"),
        "{out:?}"
    );
    let entry = "\n[[files]]\nsource = \"app.json\"\nmode = \"0640\"\n";
    assert!(out.stderr.contains(entry), "{out:?}");
    fx.ok(&["status"]);
}

/// The entry that the notice prints is valid configuration.
#[test]
fn a_listed_copy_needs_no_registration() {
    let fx = repo("[[files]]\nsource = \"app.json\"\nmode = \"0640\"\n");
    set_mode(&fx.write_home("app.json", "{}\n"), 0o640);
    let out = fx.ok(&["import", "--copy", "app.json"]);
    assert!(registered(&fx, "files").is_empty());
    assert!(!out.stderr.contains("registered on this machine"), "{out:?}");
    fx.ok(&["status"]);
}

#[test]
fn copy_mode_copies_by_default_and_links_on_request() {
    let fx = repo("[defaults]\nmode = \"copy\"\n");
    let copy = fx.write_home("a", "a\n");
    let link = fx.write_home("b", "b\n");
    fx.ok(&["import", "a"]);
    assert!(is_regular(&copy));
    assert_eq!(registered(&fx, "files"), ["a"]);
    fx.ok(&["import", "--link", "b"]);
    assert_eq!(registered(&fx, "links"), ["b"]);
    fx.ok(&["apply"]);
    assert!(is_symlink(&link) && is_regular(&copy));
}

/// The fixture's sudo fails, so a run that needs it fails too.
#[test]
fn a_system_file_becomes_a_copy_without_sudo() {
    let fx = repo("");
    let original = write_file(&fx.root_path("etc/app.conf"), "a\n");
    let before = inode(&original);
    let etc = original.parent().unwrap();
    set_mode(etc, 0o555);
    let out = fx.run(&["import", original.to_str().unwrap()]);
    let status = fx.run(&["status"]);
    set_mode(etc, 0o755);
    assert_eq!((out.code, status.code), (0, 0), "{out:?}\n{status:?}");
    assert_eq!(read(&fx.repo.join("rustowroot/etc/app.conf")), "a\n");
    assert_eq!(inode(&original), before);
    assert_eq!(registered(&fx, "files"), ["rustowroot/etc/app.conf"]);
}

#[test]
fn a_system_file_cannot_be_a_link() {
    let fx = repo("");
    let original = write_file(&fx.root_path("etc/x"), "x\n");
    let args = ["--link", original.to_str().unwrap()];
    refused(&fx, &args, 2, "system files deploy only as copies");
}

#[test]
fn a_path_outside_both_targets_is_refused() {
    let fx = repo("");
    let outside = write_file(&fx.base.join("x"), "x\n");
    refused(&fx, &[outside.to_str().unwrap()], 2, "is not below");
}

#[test]
fn a_private_file_gives_a_notice_without_its_content() {
    let fx = repo("");
    let original = fx.write_home(".netrc", "s3cret\n");
    set_mode(&original, 0o600);
    let out = fx.ok(&["import", "-n", ".netrc"]);
    assert!(out.stderr.contains("others cannot read the original"), "{out:?}");
    let out = fx.ok(&["import", ".netrc"]);
    assert!(out.stderr.contains("others cannot read the original"), "{out:?}");
    assert!(out.stderr.contains("`rustow enc .netrc`"), "{out:?}");
    assert!(!out.stderr.contains("s3cret") && !out.stdout.contains("s3cret"));
    assert_eq!(mode(&fx.repo.join(".netrc")), 0o600);
}

#[test]
fn quiet_prints_no_notice() {
    let fx = repo("");
    set_mode(&fx.write_home(".netrc", "s3cret\n"), 0o600);
    let out = fx.ok(&["import", "-q", "--copy", ".netrc"]);
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("", ""));
}

#[test]
fn link_and_copy_exclude_each_other() {
    let fx = repo("");
    fx.write_home("x", "x\n");
    refused(&fx, &["--link", "--copy", "x"], 2, "cannot be used with");
}

#[test]
fn a_template_replaces_the_original_with_a_link_to_the_render() {
    let fx = repo("");
    let original = fx.write_home(".gitconfig", "[user]\n");
    let out = fx.ok(&["import", "--template", ".gitconfig"]);
    assert!(
        out.stdout
            .contains("<- .gitconfig.tmpl (template+link): original replaced by a link"),
        "{out:?}"
    );
    assert_eq!(read(&fx.repo.join(".gitconfig.tmpl")), "[user]\n");
    assert!(is_symlink(&original));
    assert_eq!(read(&original), "[user]\n");
    fx.ok(&["status"]);
}

#[test]
fn text_that_renders_differently_is_refused() {
    let fx = repo("");
    for text in [
        "k3y {{ x }}\n",
        "k3y {% if %}\n",
        "k3y {# c #}\n",
        "{%- meta.os == \"linux\" %}\nk3y\n",
    ] {
        fx.write_home("x", text);
        let out = refused(&fx, &["--template", "x"], 2, "is not a template as it is");
        assert!(!out.stderr.contains("k3y"), "{out:?}");
    }
    fs::write(fx.home_path("x"), b"\xff\n").unwrap();
    refused(&fx, &["--template", "x"], 2, "is not a template as it is");
}

#[test]
fn text_survives_byte_for_byte() {
    for text in ["a\r\nb\r\n", "no newline", "", "\n\n  a \n\n"] {
        let fx = repo("");
        let original = fx.write_home("x", text);
        fx.ok(&["import", "--template", "x"]);
        assert!(is_symlink(&original), "{text:?}");
        assert_eq!(read(&original), text);
    }
}

#[test]
fn an_executable_template_keeps_its_mode() {
    let fx = repo("");
    let original = fx.write_home("run", "#!/bin/sh\n");
    set_mode(&original, 0o755);
    let before = inode(&original);
    let out = fx.ok(&["import", "--template", "run"]);
    assert!(
        out.stdout.contains("(template+copy): original left in place"),
        "{out:?}"
    );
    let text = "{%- meta.mode = \"0755\" %}\n#!/bin/sh\n";
    assert_eq!(read(&fx.repo.join("run.tmpl")), text);
    assert_eq!((inode(&original), mode(&original)), (before, 0o755));
    fx.ok(&["status"]);
    // The next machine gets the mode too.
    fs::remove_file(&original).unwrap();
    fx.ok(&["apply"]);
    assert_eq!((read(&original).as_str(), mode(&original)), ("#!/bin/sh\n", 0o755));
}

#[test]
fn a_system_template_keeps_a_mode_other_than_0644() {
    let fx = repo("");
    let a = write_file(&fx.root_path("etc/a"), "a\n");
    let b = write_file(&fx.root_path("etc/b"), "b\n");
    set_mode(&a, 0o440);
    set_mode(&b, 0o644);
    let before = (inode(&a), inode(&b));
    let out = fx.ok(&["import", "--template", a.to_str().unwrap(), b.to_str().unwrap()]);
    let text = |name: &str| read(&fx.repo.join("rustowroot/etc").join(name));
    assert_eq!(text("a.tmpl"), "{%- meta.mode = \"0440\" %}\na\n");
    assert_eq!(text("b.tmpl"), "b\n");
    assert_eq!((inode(&a), inode(&b)), before);
    // An encrypted template has no meta block, so `enc` alone would break it.
    assert!(out.stderr.contains("move meta.mode to [[template_rules]]"), "{out:?}");
    fx.ok(&["status"]);
}

#[test]
fn a_template_in_copy_mode_is_a_copy_with_its_mode() {
    let fx = repo("[defaults]\nmode = \"copy\"\n");
    let original = fx.write_home("x", "x\n");
    set_mode(&original, 0o600);
    let out = fx.ok(&["import", "--template", "x"]);
    assert!(out.stdout.contains("(template+copy)"), "{out:?}");
    assert_eq!(read(&fx.repo.join("x.tmpl")), "{%- meta.mode = \"0600\" %}\nx\n");
    assert!(is_regular(&original));
}

#[test]
fn a_template_rule_keeps_its_metadata() {
    let fx = repo("[[template_rules]]\nsource = \"run.tmpl\"\nmode = \"0755\"\n");
    set_mode(&fx.write_home("run", "#!/bin/sh\n"), 0o755);
    fx.ok(&["import", "--template", "run"]);
    assert_eq!(read(&fx.repo.join("run.tmpl")), "#!/bin/sh\n");
    fx.ok(&["status"]);
}

#[test]
fn an_edited_cache_entry_stays() {
    let fx = repo("");
    let original = fx.write_home("x", "x\n");
    fx.ok(&["import", "--template", "x"]);
    let cache = original.canonicalize().unwrap();
    fs::write(&cache, "edited\n").unwrap();
    fs::remove_file(&original).unwrap();
    fs::write(&original, "x\n").unwrap();
    let out = fx.run(&["import", "--template", "x"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.contains("cache entry"), "{out:?}");
    assert_eq!((read(&cache).as_str(), read(&original).as_str()), ("edited\n", "x\n"));
}

#[test]
fn a_repeated_template_import_changes_nothing() {
    let fx = repo("");
    set_mode(&fx.write_home("run", "#!/bin/sh\n"), 0o755);
    fx.write_home("x", "x\n");
    fx.ok(&["import", "--template", "run", "x"]);
    let out = fx.ok(&["import", "--template", "run", "x"]);
    assert!(out.stdout.contains("0 changed, 2 unchanged"), "{out:?}");
}

/// A run that was killed made its links but saved no state.
#[test]
fn a_repeat_finishes_a_run_that_saved_no_state() {
    let fx = repo("");
    for name in ["a", "b", "t"] {
        fx.write_home(name, "x\n");
    }
    fx.ok(&["import", "a"]);
    fx.ok(&["import", "--template", "t"]);
    for entry in fs::read_dir(fx.state.join("rustow")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|x| x == "json") {
            fs::remove_file(path).unwrap();
        }
    }
    // The link is no original to copy.
    refused(&fx, &["--copy", "a"], 2, "is a symlink");
    let out = fx.ok(&["import", "-n", "a", "b"]);
    assert!(
        out.stdout.contains("<- a (link): already a link to the repository"),
        "{out:?}"
    );
    let out = fx.ok(&["import", "a", "b"]);
    assert!(
        out.stdout.contains("<- a (link): already a link to the repository"),
        "{out:?}"
    );
    assert!(is_symlink(&fx.home_path("b")));
    let out = fx.ok(&["import", "--template", "t"]);
    assert!(!out.stderr.contains("others cannot read"), "{out:?}");
    let status = fx.ok(&["status"]);
    assert!(status.stdout.contains("3 ok, 0 need attention"), "{status:?}");
}

#[test]
fn another_option_for_an_imported_file_is_refused() {
    let fx = repo("");
    fx.write_home("x", "x\n");
    fx.write_home("t", "t\n");
    fx.ok(&["import", "x"]);
    fx.ok(&["import", "--template", "t"]);
    refused(&fx, &["--copy", "x"], 2, "is imported already as x (link)");
    refused(&fx, &["--template", "x"], 2, "is imported already as x (link)");
    refused(
        &fx,
        &["--link", "t"],
        2,
        "is imported already as t.tmpl (template+link)",
    );
    fx.ok(&["import", "--link", "x"]);
    fx.ok(&["import", "--template", "t"]);
    fx.ok(&["import", "x", "t"]);
}

#[test]
fn a_dry_run_says_that_a_copy_stays_in_place() {
    let fx = repo("");
    fx.write_home("x", "x\n");
    let out = fx.ok(&["import", "-n", "--copy", "x"]);
    assert!(out.stdout.contains("<- x (copy): original left in place"), "{out:?}");
}

/// The pattern `x/` ignores only directories.
#[test]
fn a_directory_pattern_does_not_ignore_a_file() {
    let rule = |pattern| {
        format!(
            "[[global_rules]]\nos = \"{}\"\nignore = [\"{pattern}\"]\n",
            std::env::consts::OS
        )
    };
    let fx = repo(&rule("x/"));
    fx.write_home("x", "x\n");
    fx.ok(&["import", "x"]);
    let fx = repo(&rule("y/"));
    fx.write(".rustowignore", "y\n");
    fx.write_home("y", "y\n");
    refused(&fx, &["y"], 2, "is ignored by .rustowignore");
}
