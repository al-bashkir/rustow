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
