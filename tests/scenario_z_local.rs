//! Facts of this machine: the Linux distribution, and `rustow.local.toml`
//! with its `class` and local `vars`.

mod common;

use common::*;

/// `ID` of os-release as a shell reads it; empty on macOS.
fn distro() -> String {
    let script = "for f in /etc/os-release /usr/lib/os-release; do [ -r $f ] && . $f && break; done; printf %s \"$ID\"";
    let out = std::process::Command::new("sh")
        .args(["-c", script])
        .env_remove("ID")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn distro_is_a_variable_and_a_condition() {
    let fx = Fixture::new();
    let distro = distro();
    fx.write(
        "rustow.toml",
        &format!(
            "version = 1\n[vars]\nrule = \"no\"\n\
             [[global_rules]]\ndistro = \"{distro}\"\nvars = {{ rule = \"yes\" }}\n\
             [[global_rules]]\ndistro = \"plan9\"\nvars = {{ rule = \"wrong\" }}\n"
        ),
    );
    fx.write(".a.tmpl", "[{{ distro }}] {{ vars.rule }}\n");
    fx.write(
        ".b.tmpl",
        &format!("{{%- meta.distro == \"{distro}\" %}}\n{{%- meta.mode = \"0600\" %}}\nb\n"),
    );
    fx.write(".c.tmpl", "{%- meta.distro == \"plan9\" %}\nc\n");
    fx.ok(&["apply"]);
    assert_eq!(read(&fx.home_path(".a")), format!("[{distro}] yes\n"));
    assert_eq!(read(&fx.home_path(".b")), "b\n");
    assert!(!fx.home_path(".c").exists());
    let status = fx.run(&["status"]);
    assert!(
        status.stdout.contains("meta.distro == \"plan9\" is false here"),
        "{status:?}"
    );
}

const LOCAL: &str = "rustow.local.toml";

#[test]
fn local_vars_win_over_the_configuration_and_its_rules() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[vars]\na = \"base\"\nb = \"base\"\nc = \"base\"\n\
         [vars.git]\nname = \"A\"\nemail = \"a@home\"\n\
         [[global_rules]]\nfamily = \"unix\"\nvars = { b = \"rule\", c = \"rule\" }\n",
    );
    fx.write(LOCAL, "[vars]\nc = \"local\"\n[vars.git]\nemail = \"a@work\"\n");
    fx.write(
        ".t.tmpl",
        "{{ vars.a }} {{ vars.b }} {{ vars.c }} {{ vars.git.name }} {{ vars.git.email }}\n",
    );
    fx.ok(&["apply"]);
    assert_eq!(read(&fx.home_path(".t")), "base rule local A a@work\n");
}

#[test]
fn class_is_a_variable_and_a_condition() {
    let fx = Fixture::new();
    fx.write(
        "rustow.toml",
        "version = 1\n[[global_rules]]\nclass = \"work\"\nignore = [\".games\"]\n",
    );
    fx.write(".games", "g\n");
    fx.write(
        ".t.tmpl",
        "{% if class == \"work\" %}proxy{% else %}[{{ class }}]{% endif %}\n",
    );
    fx.write(".m.tmpl", "{%- meta.class == \"work\" %}\nm\n");
    fx.ok(&["apply"]);
    assert_eq!(read(&fx.home_path(".t")), "[]\n", "no local file: the class is empty");
    assert!(is_symlink(&fx.home_path(".games")) && !fx.home_path(".m").exists());

    fx.write(LOCAL, "class = \"work\"\n");
    let out = fx.ok(&["apply"]);
    assert_eq!(read(&fx.home_path(".t")), "proxy\n");
    assert_eq!(read(&fx.home_path(".m")), "m\n");
    assert!(!fx.home_path(".games").exists(), "{out:?}");
    let named = fx.run(&["apply", ".games"]);
    assert_eq!(named.code, 2, "{named:?}");
    assert!(
        named.stderr.contains("[[global_rules]] #1 (class == \"work\")"),
        "{named:?}"
    );
}

/// An error names the local file and the place, never a value.
#[test]
fn a_bad_local_file_is_a_configuration_error_without_values() {
    let fx = Fixture::new();
    fx.write(".bashrc", "b\n");
    for (text, want) in [
        (
            "class = 4711\n",
            "line 1, column 9, key class: invalid type, expected a string",
        ),
        (
            "secret = \"S3CRET\"\n",
            "line 1, column 1, key secret: unknown field `secret`, expected `class` or `vars`",
        ),
        ("[vars]\nt = \"S3CRET\" extra\n", "line 2, column 14, key vars.t: "),
    ] {
        fx.write(LOCAL, text);
        let out = fx.run(&["apply"]);
        assert_eq!(out.code, 2, "{out:?}");
        assert!(out.stderr.contains(&format!("rustow.local.toml: {want}")), "{out:?}");
        assert!(
            !out.stderr.contains("S3CRET") && !out.stderr.contains("4711"),
            "{out:?}"
        );
        assert!(!fx.home_path(".bashrc").exists());
    }
}

/// A local file that rustow cannot use is an error, never "no local file".
#[test]
fn a_local_file_that_is_no_readable_file_is_an_error() {
    let fx = Fixture::new();
    fx.write(".bashrc", "b\n");
    let local = fx.repo.join(LOCAL);
    std::os::unix::fs::symlink("nowhere", &local).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("is a symlink that does not resolve"), "{out:?}");
    std::fs::remove_file(&local).unwrap();
    std::fs::create_dir(&local).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("is not a regular file"), "{out:?}");
    std::fs::remove_dir(&local).unwrap();
    // A symlink to a file works, as for rustow.toml.
    let real = write_file(&fx.base.join("real.toml"), "class = \"work\"\n");
    std::os::unix::fs::symlink(real, &local).unwrap();
    fx.write(".t.tmpl", "{{ class }}\n");
    fx.ok(&["apply"]);
    assert_eq!(read(&fx.home_path(".t")), "work\n");
}

/// The local file can hold private values: nothing deploys it.
#[test]
fn the_local_file_never_deploys() {
    let fx = Fixture::new();
    fx.write(".rustowignore", "!rustow.local.toml\n");
    fx.write(LOCAL, "[vars]\nx = 1\n");
    fx.write(".bashrc", "b\n");
    fx.ok(&["apply"]);
    assert!(is_symlink(&fx.home_path(".bashrc")));
    assert!(!fx.home_path(LOCAL).exists());
    for args in [&["apply", LOCAL][..], &["file", "add", LOCAL], &["link", LOCAL]] {
        let out = fx.run(args);
        assert_eq!(out.code, 2, "{out:?}");
        assert!(out.stderr.contains("is reserved"), "{out:?}");
    }
    // `import ~/rustow.local.toml` would put the file at this place.
    std::fs::remove_file(fx.repo.join(LOCAL)).unwrap();
    let file = fx.write_home(LOCAL, "mine\n");
    let out = fx.run(&["import", file.to_str().unwrap()]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(out.stderr.contains("is reserved"), "{out:?}");
    assert_eq!(read(&file), "mine\n");
}

#[test]
fn a_local_file_that_git_would_commit_gets_a_note_until_init() {
    let note = "note: Git does not ignore rustow.local.toml; run `rustow init` to add it to .gitignore";
    let fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".gitignore", "/.rustowcache/\n");
    fx.write(".bashrc", "b\n");
    assert!(
        !fx.ok(&["apply"]).stderr.contains("Git does not ignore"),
        "no local file"
    );
    fx.write(LOCAL, "class = \"work\"\n");
    fx.write(".gitignore", "/.rustowcache/\nrustow.local.toml/\n"); // Only a directory of that name.
    for args in [&["apply"][..], &["status"]] {
        let out = fx.ok(args);
        assert!(out.stderr.contains(note), "{out:?}");
    }
    let init = fx.ok(&["init"]);
    assert!(init.stdout.contains("added /rustow.local.toml"), "{init:?}");
    assert!(!fx.ok(&["apply"]).stderr.contains("Git does not ignore"));
    assert_eq!(
        read(&fx.repo.join(".gitignore")),
        "/.rustowcache/\nrustow.local.toml/\n/rustow.local.toml\n"
    );
    assert_eq!(read(&fx.repo.join(LOCAL)), "class = \"work\"\n", "init keeps the file");

    // Git does not read a .gitignore that is a symlink.
    let target = write_file(&fx.base.join("ignore"), "rustow.local.toml\n");
    std::fs::remove_file(fx.repo.join(".gitignore")).unwrap();
    std::os::unix::fs::symlink(target, fx.repo.join(".gitignore")).unwrap();
    let out = fx.ok(&["apply"]);
    assert!(out.stderr.contains(note), "{out:?}");
}

/// The local file decides the class and the variables of system files. One
/// that another user can change makes each system item a conflict, for a
/// deploy and for a removal, as rustow.toml does. Home items deploy.
#[test]
fn a_local_file_that_others_can_change_blocks_system_files() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("rustowroot/etc/old.conf.tmpl", "x\n");
    fx.ok(&["apply"]);
    fx.write(
        "rustow.toml",
        "version = 1\n[[global_rules]]\nclass = \"work\"\nignore = [\"/rustowroot/etc/old.conf.tmpl\"]\n",
    );
    fx.write("rustowroot/etc/app.conf.tmpl", "{{ vars.x }}\n");
    fx.write(".home.conf", "h\n");
    let local = fx.write(LOCAL, "class = \"work\"\nvars = { x = 1 }\n");
    std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o666)).unwrap();
    let why = |verb: &str| {
        format!(
            "untrusted source: {} is writable by others; another user can change what rustow {verb} as root",
            local.display()
        )
    };

    let out = fx.run(&["apply", "--force"]);
    assert_eq!(out.code, 3, "{out:?}");
    assert!(out.stdout.contains(&why("installs")), "{out:?}");
    assert!(out.stdout.contains(&why("removes")), "{out:?}");
    assert!(!fx.root_path("etc/app.conf").exists());
    assert!(fx.root_path("etc/old.conf").exists());
    assert!(is_symlink(&fx.home_path(".home.conf")), "home items deploy: {out:?}");
    let check = fx.run(&["check"]);
    assert_eq!(check.code, 1, "{check:?}");
    assert!(check.stdout.contains(&why("installs")), "{check:?}");

    std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o600)).unwrap();
    fx.ok(&["apply"]);
    assert_eq!(read(&fx.root_path("etc/app.conf")), "1\n");
    assert!(!fx.root_path("etc/old.conf").exists());
}

#[test]
fn doctor_shows_the_facts_and_no_variable() {
    let fx = Fixture::new();
    fx.ok(&["init"]);
    let out = fx.ok(&["doctor"]);
    let machine = |class: &str| {
        let os = std::env::consts::OS;
        format!("info  machine: os \"{os}\", distro \"{}\", class \"{class}\"", distro())
    };
    assert!(
        out.stdout.contains(&format!("{} (no {LOCAL})\n", machine(""))),
        "{out:?}"
    );
    fx.write(LOCAL, "class = \"work\"\n[vars]\nt = \"S3CRET\"\n");
    let out = fx.ok(&["doctor"]);
    assert!(
        out.stdout.contains(&format!("{} ({LOCAL} found)\n", machine("work"))),
        "{out:?}"
    );
    assert!(!out.stdout.contains("S3CRET"), "{out:?}");
}

/// A repository found from the working directory must be safe, also its
/// local file: it has the last word on each variable of a home template.
#[test]
fn a_found_repository_with_a_local_file_that_others_can_change_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let mut fx = Fixture::new();
    fx.write("rustow.toml", "version = 1\n");
    fx.write(".t.tmpl", "{{ vars.x }}\n");
    let local = fx.write(LOCAL, "vars = { x = 1 }\n");
    std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o666)).unwrap();
    fx.env_repo = false;
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(
        out.stderr
            .contains(&format!("{} is writable by others", local.display())),
        "{out:?}"
    );
    assert!(!fx.home_path(".t").exists());
    std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o600)).unwrap();
    fx.ok(&["apply"]);

    // The local file alone does not mark a repository.
    std::fs::remove_file(fx.repo.join("rustow.toml")).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(!out.stderr.contains("is writable"), "{out:?}");
}

#[test]
fn a_local_file_that_the_user_cannot_read_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        eprintln!("SKIP: root reads every file");
        return;
    }
    let fx = Fixture::new();
    fx.write(".bashrc", "b\n");
    let local = fx.write(LOCAL, "class = \"work\"\n");
    std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o000)).unwrap();
    let out = fx.run(&["apply"]);
    assert_eq!(out.code, 2, "{out:?}");
    assert!(
        out.stderr.contains(LOCAL) && out.stderr.contains("Permission denied"),
        "{out:?}"
    );
    assert!(!fx.home_path(".bashrc").exists());
}
