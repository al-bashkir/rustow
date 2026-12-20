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
