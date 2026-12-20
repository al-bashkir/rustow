//! MiniJinja rendering. Undefined variables are errors, nothing is
//! auto-escaped, trailing newlines are kept, and templates cannot read
//! files or run programs.

use std::path::Path;

use minijinja::syntax::SyntaxConfig;
use minijinja::{AutoEscape, Environment, UndefinedBehavior};
use nix::fcntl::OFlag;
use serde_json::{Value, json};

use crate::config::{LARGEST_ID, MAX_FILE_SIZE, Metadata, Owner, owner_id, parse_destination, parse_mode, parse_owner};
use crate::fsops;
use crate::hash::Hash;
use crate::paths::RelPath;

/// The built-in facts about this machine that templates and meta conditions read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Host {
    pub os: String,
    pub arch: String,
    pub family: String,
    pub hostname: String,
    pub username: String,
    /// `ID` of os-release (`fedora`, `ubuntu`); empty without one, as on macOS.
    pub distro: String,
    /// `class` of `rustow.local.toml`; empty when not set.
    pub class: String,
}

impl Host {
    /// The facts that the system gives, and the class from the local file.
    pub fn current(class: String) -> Host {
        let username = nix::unistd::User::from_uid(nix::unistd::geteuid())
            .ok()
            .flatten()
            .map(|u| u.name)
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_default();
        let hostname = nix::unistd::gethostname()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_default();
        Host {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            family: std::env::consts::FAMILY.into(),
            hostname,
            username,
            distro: distro(),
            class,
        }
    }

    pub fn get(&self, fact: Fact) -> &str {
        match fact {
            Fact::Os => &self.os,
            Fact::Arch => &self.arch,
            Fact::Family => &self.family,
            Fact::Hostname => &self.hostname,
            Fact::Username => &self.username,
            Fact::Distro => &self.distro,
            Fact::Class => &self.class,
        }
    }
}

/// `ID` of `/etc/os-release`, else of `/usr/lib/os-release` (os-release(5)).
fn distro() -> String {
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|f| fsops::read_limited(Path::new(f), OFlag::empty(), MAX_FILE_SIZE).ok())
        .map(|bytes| distro_id(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

/// The value of `ID=` in the text of an os-release file, without its
/// quotes; empty without one. A shell reads the file, so the last one counts.
fn distro_id(text: &str) -> String {
    let value = text.lines().rev().find_map(|l| l.trim().strip_prefix("ID="));
    let value = value.unwrap_or_default();
    ['"', '\'']
        .iter()
        .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(value)
        .to_owned()
}

/// Template context: the facts of `host`, the user and the merged `vars`.
pub fn context(vars: &serde_json::Map<String, Value>, host: &Host, home_dir: &Path) -> Value {
    json!({
        "os": host.os,
        "arch": host.arch,
        "family": host.family,
        "hostname": host.hostname,
        "username": host.username,
        "distro": host.distro,
        "class": host.class,
        "uid": nix::unistd::geteuid().as_raw(),
        "gid": nix::unistd::getegid().as_raw(),
        "home_dir": home_dir.display().to_string(),
        "vars": vars,
    })
}

/// The bytes of template `name` as text. The planner and `check` both use it.
pub fn text<'a>(name: &str, bytes: &'a [u8]) -> Result<&'a str, String> {
    std::str::from_utf8(bytes).map_err(|_| format!("template {name} is not valid UTF-8"))
}

/// Renders `source`. Errors name the template and line, never values.
pub fn render(name: &str, source: &str, context: &Value) -> Result<String, String> {
    render_at(name, source, context, 0)
}

/// Renders a plaintext template: the meta block is removed first, and
/// error lines still count from the top of the file.
pub fn render_plain(name: &str, text: &str, context: &Value) -> Result<String, String> {
    let block = split_meta(text).map_err(|e| format!("template {name}, meta block {e}"))?;
    render_at(name, block.body, context, block.lines)
}

/// The evaluation limit of one render (MiniJinja fuel: about one unit per
/// instruction). Real templates use far less; an endless loop stops here.
/// It bounds time only: the memory of intermediate values is not bounded.
const FUEL: u64 = 10_000_000;

/// Renders `source`, which starts `offset` lines into the template file.
fn render_at(name: &str, source: &str, context: &Value, offset: usize) -> Result<String, String> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_auto_escape_callback(|_| AutoEscape::None);
    env.set_fuel(Some(FUEL));
    let syntax = SyntaxConfig::builder()
        .keep_trailing_newline(true)
        .build()
        .map_err(|e| e.to_string())?;
    env.set_syntax(syntax);
    let describe = |e: minijinja::Error| {
        let why = match (e.kind(), e.detail()) {
            (minijinja::ErrorKind::OutOfFuel, _) => "exceeded the evaluation limit".to_owned(),
            (kind, Some(detail)) if SAFE_DETAILS.iter().any(|p| fits(p, detail)) => format!("{kind}: {detail}"),
            (kind, _) => kind.to_string(),
        };
        match e.line() {
            Some(line) => format!("template {name}, line {}: {why}", line + offset),
            None => format!("template {name}: {why}"),
        }
    };
    let template = env.template_from_named_str(name, source).map_err(describe)?;
    // `Template::render` reserves twice the template text, rounded up to a
    // power of two; most output is about as long as the text.
    let mut out = Vec::with_capacity(source.len());
    template
        .render_captured_to(minijinja::value::Serde(context), &mut out)
        .map_err(describe)?;
    Ok(String::from_utf8(out).expect("MiniJinja writes only text"))
}

/// MiniJinja error details whose `{}` slots hold only a word of
/// `TYPE_WORDS`. Other details can quote a value or the template text, so
/// they stay hidden.
const SAFE_DETAILS: &[&str] = &[
    "tried to use {} operator on unsupported types {} and {}",
    "{} is not iterable",
    "not iterable",
    "cannot convert {} to {}",
    "cannot calculate length of value of type {}",
    "cannot join value of type {}",
    "can only sum numbers, got {}",
    "value of type {} cannot be sliced",
    "invalid float literal",
];

/// MiniJinja's value kinds, operators and conversion targets.
const TYPE_WORDS: &[&str] = &[
    "undefined",
    "none",
    "bool",
    "number",
    "string",
    "bytes",
    "sequence",
    "map",
    "iterator",
    "plain object",
    "invalid value",
    "integer",
    "float",
    "char",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "+",
    "-",
    "*",
    "/",
    "//",
    "%",
    "**",
];

/// Whether `detail` is `pattern` with each `{}` replaced by a word of `TYPE_WORDS`.
fn fits(pattern: &str, detail: &str) -> bool {
    let mut parts = pattern.split("{}");
    let Some(mut rest) = parts.next().and_then(|head| detail.strip_prefix(head)) else {
        return false;
    };
    for literal in parts {
        let end = if literal.is_empty() {
            Some(rest.len())
        } else {
            rest.find(literal)
        };
        match end {
            Some(end) if TYPE_WORDS.contains(&&rest[..end]) => rest = &rest[end + literal.len()..],
            _ => return false,
        }
    }
    rest.is_empty()
}

/// A host fact that a meta condition compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    Os,
    Arch,
    Family,
    Hostname,
    Username,
    Distro,
    Class,
}

impl Fact {
    fn parse(key: &str) -> Option<Fact> {
        Some(match key {
            "os" => Fact::Os,
            "arch" => Fact::Arch,
            "family" => Fact::Family,
            "hostname" => Fact::Hostname,
            "username" => Fact::Username,
            "distro" => Fact::Distro,
            "class" => Fact::Class,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Fact::Os => "os",
            Fact::Arch => "arch",
            Fact::Family => "family",
            Fact::Hostname => "hostname",
            Fact::Username => "username",
            Fact::Distro => "distro",
            Fact::Class => "class",
        }
    }
}

/// `meta.<fact> == "<value>"`: the template deploys only when it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub fact: Fact,
    pub value: String,
}

impl std::fmt::Display for Condition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "meta.{} == \"{}\"", self.fact.name(), self.value)
    }
}

/// How a template deploys: `meta.type`, or a copy when the block sets metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateType {
    Link,
    /// A copy with the metadata of the block (empty for `meta.type = "copy"` alone).
    Copy(Metadata),
}

/// What a template's meta block says: how and where it deploys, and when.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateMeta {
    /// None when the block sets no type and no metadata.
    pub kind: Option<TemplateType>,
    /// `meta.destination`, relative to the target root of the source's scope.
    pub destination: Option<RelPath>,
    pub conditions: Vec<Condition>,
}

const LINK_METADATA: &str = "meta.type = \"link\" cannot have a mode, an owner or a group";

impl TemplateMeta {
    /// The first condition that is false on `host`.
    pub fn failed(&self, host: &Host) -> Option<&Condition> {
        self.conditions.iter().find(|c| host.get(c.fact) != c.value)
    }
}

/// A template split into its meta block and the text to render.
#[derive(Debug)]
pub struct MetaBlock<'a> {
    pub meta: TemplateMeta,
    /// The text after the meta block.
    pub body: &'a str,
    /// Number of meta lines removed from the top.
    pub lines: usize,
}

/// Reads the meta block: the run of `{%- meta.<key> = | == <value> %}`
/// lines at the top of `text`. Errors start with "line N: ".
pub fn split_meta(text: &str) -> Result<MetaBlock<'_>, String> {
    let mut meta = TemplateMeta::default();
    let mut seen = Vec::new();
    let mut body = text;
    let mut lines = 0;
    while !body.is_empty() {
        let (line, after) = body.split_once('\n').unwrap_or((body, ""));
        let Some(stmt) = meta_line(line) else { break };
        lines += 1;
        if seen.contains(&stmt.key) {
            return Err(format!("line {lines}: meta.{} is set twice", stmt.key));
        }
        seen.push(stmt.key);
        apply(&mut meta, &stmt).map_err(|e| format!("line {lines}: {e}"))?;
        body = after;
    }
    Ok(MetaBlock { meta, body, lines })
}

enum MetaValue<'a> {
    Text(&'a str),
    Number(&'a str),
}

struct Stmt<'a> {
    key: &'a str,
    test: bool,
    value: MetaValue<'a>,
}

/// One meta line, or None when the line is not one.
fn meta_line(line: &str) -> Option<Stmt<'_>> {
    let s = line.trim_end_matches([' ', '\t', '\r']).trim_start_matches([' ', '\t']);
    let s = s.strip_prefix("{%")?;
    let s = s.strip_prefix('-').unwrap_or(s).trim_start();
    let s = s.strip_prefix("meta.")?;
    let key_len = s.bytes().take_while(u8::is_ascii_lowercase).count();
    let (key, s) = s.split_at(key_len);
    let (test, s) = operator(s.trim_start())?;
    let (value, s) = meta_value(s.trim_start())?;
    let s = s.trim_start();
    let s = s.strip_prefix('-').unwrap_or(s);
    (!key.is_empty() && s == "%}").then_some(Stmt { key, test, value })
}

/// `==` (a test, true) or `=` (a setting, false), and the text after it.
fn operator(s: &str) -> Option<(bool, &str)> {
    match s.strip_prefix("==") {
        Some(rest) => Some((true, rest)),
        None => Some((false, s.strip_prefix('=')?)),
    }
}

/// A double-quoted string without `"` or `\` inside, or a run of digits; and the text after it.
fn meta_value(s: &str) -> Option<(MetaValue<'_>, &str)> {
    if let Some(rest) = s.strip_prefix('"') {
        let (inner, rest) = rest.split_once('"')?;
        return (!inner.contains('\\')).then_some((MetaValue::Text(inner), rest));
    }
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0).then_some((MetaValue::Number(&s[..n]), &s[n..]))
}

/// Adds one meta statement to `meta`; the error is without the line.
fn apply(meta: &mut TemplateMeta, stmt: &Stmt) -> Result<(), String> {
    if let Some(fact) = Fact::parse(stmt.key) {
        return add_condition(meta, fact, stmt);
    }
    if stmt.test {
        return Err(format!("meta.{} is a setting; use =", stmt.key));
    }
    match stmt.key {
        "type" => set_type(&mut meta.kind, stmt),
        "destination" => set_destination(meta, stmt),
        "mode" => set_mode(&mut meta.kind, stmt),
        _ => add_owner(&mut meta.kind, stmt),
    }
}

fn set_destination(meta: &mut TemplateMeta, stmt: &Stmt) -> Result<(), String> {
    let dest = parse_destination(text_value(stmt)?).map_err(|e| format!("meta.{e}"))?;
    meta.destination = Some(dest);
    Ok(())
}

fn set_mode(kind: &mut Option<TemplateType>, stmt: &Stmt) -> Result<(), String> {
    copy_metadata(kind)?.mode = Some(parse_mode(text_value(stmt)?)?);
    Ok(())
}

/// `meta.type`; "copy" keeps the metadata that lines above it set.
fn set_type(kind: &mut Option<TemplateType>, stmt: &Stmt) -> Result<(), String> {
    match (text_value(stmt)?, kind.is_some()) {
        ("copy", _) => copy_metadata(kind).map(drop),
        ("link", false) => {
            *kind = Some(TemplateType::Link);
            Ok(())
        }
        ("link", true) => Err(LINK_METADATA.into()),
        _ => Err("meta.type must be \"link\" or \"copy\"".into()),
    }
}

/// The metadata of a copy: a setting makes the template one, and a link has none.
fn copy_metadata(kind: &mut Option<TemplateType>) -> Result<&mut Metadata, String> {
    match kind.get_or_insert_with(|| TemplateType::Copy(Metadata::default())) {
        TemplateType::Copy(m) => Ok(m),
        TemplateType::Link => Err(LINK_METADATA.into()),
    }
}

fn add_condition(meta: &mut TemplateMeta, fact: Fact, stmt: &Stmt) -> Result<(), String> {
    if !stmt.test {
        return Err(format!("meta.{} is a condition; use ==", stmt.key));
    }
    let value = text_value(stmt)?.to_owned();
    meta.conditions.push(Condition { fact, value });
    Ok(())
}

/// `meta.uid`, `meta.owner`, `meta.gid` or `meta.group`; any other key is unknown.
fn add_owner(kind: &mut Option<TemplateType>, stmt: &Stmt) -> Result<(), String> {
    let key = stmt.key;
    let (slot, id_key, name_key) = match key {
        "uid" | "owner" => (&mut copy_metadata(kind)?.owner, "uid", "owner"),
        "gid" | "group" => (&mut copy_metadata(kind)?.group, "gid", "group"),
        _ => return Err(format!("unknown meta key 'meta.{key}'")),
    };
    *slot = Some(owner_value(stmt, slot.is_some(), id_key, name_key)?);
    Ok(())
}

/// The owner or group of `meta.<id_key>` (a number) or `meta.<name_key>` (a name).
fn owner_value(stmt: &Stmt, already: bool, id_key: &str, name_key: &str) -> Result<Owner, String> {
    if already {
        return Err(format!("meta.{id_key} and meta.{name_key} cannot both be set"));
    }
    if stmt.key == id_key {
        let MetaValue::Number(n) = stmt.value else {
            return Err(format!("meta.{id_key} needs a whole number"));
        };
        return n
            .parse()
            .ok()
            .and_then(owner_id)
            .ok_or_else(|| format!("meta.{id_key} {n} is too large; {LARGEST_ID}"));
    }
    parse_owner(name_key, text_value(stmt)?)
}

fn text_value<'a>(stmt: &Stmt<'a>) -> Result<&'a str, String> {
    match stmt.value {
        MetaValue::Text(t) => Ok(t),
        MetaValue::Number(_) => Err(format!("meta.{} needs a quoted string", stmt.key)),
    }
}

/// Identity of one rendering: changes when the template or any context value changes.
pub fn render_id(source: &[u8], context: &Value) -> Hash {
    Hash::of_parts(&[source, context.to_string().as_bytes()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Value {
        context(
            json!({ "editor": "nvim", "git": { "user_name": "Example User" } })
                .as_object()
                .unwrap(),
            &Host::current(String::new()),
            Path::new("/home/u"),
        )
    }

    #[test]
    fn renders_vars_builtins_and_keeps_trailing_newline() {
        let out = render(
            "t",
            "{{ vars.git.user_name }} {{ vars.editor }} {{ home_dir }}\n",
            &ctx(),
        )
        .unwrap();
        assert_eq!(out, "Example User nvim /home/u\n");
    }

    #[test]
    fn builtins_are_present() {
        let c = ctx();
        assert_eq!(c["os"], std::env::consts::OS);
        assert_eq!(c["arch"], std::env::consts::ARCH);
        for key in ["hostname", "username"] {
            assert!(c[key].as_str().is_some_and(|s| !s.is_empty()), "{key}: {c}");
        }
        assert!(c["uid"].is_u64() && c["gid"].is_u64());
    }

    #[test]
    fn os_conditionals_work() {
        let src = "{% if os == \"linux\" %}cache{% elif os == \"macos\" %}osxkeychain{% endif %}";
        let out = render("t", src, &ctx()).unwrap();
        assert_eq!(
            out,
            if cfg!(target_os = "macos") {
                "osxkeychain"
            } else {
                "cache"
            }
        );
    }

    #[test]
    fn missing_variable_is_error_naming_template() {
        let e = render(".gitconfig.tmpl", "a\n{{ vars.nope.deeper }}\n", &ctx()).unwrap_err();
        assert!(e.contains(".gitconfig.tmpl") && e.contains("line 2"), "{e}");
        assert!(render("t", "{% if vars.nope %}x{% endif %}", &ctx()).is_err());
        assert_eq!(
            render("t", "{% if vars.nope is defined %}x{% endif %}", &ctx()).unwrap(),
            ""
        );
    }

    /// A detail that names only types says what is wrong; a detail that
    /// can quote a value stays hidden.
    #[test]
    fn errors_show_a_detail_only_when_it_names_no_value() {
        let c = context(
            json!({ "s": "x", "pin": 4711 }).as_object().unwrap(),
            &host(),
            Path::new("/h"),
        );
        let e = render("t", "{{ vars.s + 1 }}", &c).unwrap_err();
        assert_eq!(
            e,
            "template t, line 1: invalid operation: tried to use + operator on unsupported types string and number"
        );
        let e = render("t", "\n{% for x in vars.pin %}{% endfor %}", &c).unwrap_err();
        assert_eq!(e, "template t, line 2: invalid operation: number is not iterable");
        // MiniJinja says "unable to calculate 4711 // 0".
        let e = render("t", "{{ vars.pin // 0 }}", &c).unwrap_err();
        assert_eq!(e, "template t, line 1: invalid operation");
    }

    #[test]
    fn syntax_error_is_reported() {
        let e = render("bad.tmpl", "{% if %}", &ctx()).unwrap_err();
        assert!(e.contains("bad.tmpl"), "{e}");
    }

    #[test]
    fn nothing_is_escaped() {
        let c = context(
            json!({ "v": "<a&\"b\">" }).as_object().unwrap(),
            &host(),
            Path::new("/h"),
        );
        assert_eq!(render("x.html", "{{ vars.v }}", &c).unwrap(), "<a&\"b\">");
        assert_eq!(render("x.json", "{{ vars.v }}", &c).unwrap(), "<a&\"b\">");
    }

    #[test]
    fn render_id_tracks_source_and_context() {
        let a = render_id(b"x", &json!({"a": 1}));
        assert_eq!(a, render_id(b"x", &json!({"a": 1})));
        assert_ne!(a, render_id(b"y", &json!({"a": 1})));
        assert_ne!(a, render_id(b"x", &json!({"a": 2})));
    }

    fn host() -> Host {
        Host {
            os: "linux".into(),
            arch: "x86_64".into(),
            family: "unix".into(),
            hostname: "laptop".into(),
            username: "me".into(),
            ..Host::default()
        }
    }

    #[test]
    fn meta_block_is_parsed_and_stripped() {
        let t = "{%- meta.os == \"linux\" %}\n{%- meta.uid = 1001 %}\n{%- meta.group = \"wheel\" %}\n\
                 {%- meta.mode = \"0600\" %}\nbody\n";
        let b = split_meta(t).unwrap();
        assert_eq!(b.body, "body\n");
        assert_eq!(b.lines, 4);
        assert_eq!(
            b.meta.kind,
            Some(TemplateType::Copy(Metadata {
                mode: Some(0o600),
                owner: Some(Owner::Id(1001)),
                group: Some(Owner::Name("wheel".into()))
            }))
        );
        assert_eq!(
            b.meta.conditions,
            vec![Condition {
                fact: Fact::Os,
                value: "linux".into()
            }]
        );
        assert!(b.meta.failed(&host()).is_none());
    }

    #[test]
    fn type_and_destination_say_how_and_where() {
        let b =
            split_meta("{%- meta.destination = \".config/app/app.conf\" %}\n{%- meta.type = \"link\" %}\n").unwrap();
        assert_eq!(b.meta.kind, Some(TemplateType::Link));
        assert_eq!(
            b.meta.destination,
            Some(RelPath::parse(".config/app/app.conf").unwrap())
        );
        let copy = |text| split_meta(text).unwrap().meta.kind;
        assert_eq!(
            copy("{%- meta.type = \"copy\" %}\n"),
            Some(TemplateType::Copy(Metadata::default()))
        );
        let mode = Some(TemplateType::Copy(Metadata {
            mode: Some(0o600),
            ..Metadata::default()
        }));
        assert_eq!(copy("{%- meta.type = \"copy\" %}\n{%- meta.mode = \"0600\" %}\n"), mode);
        assert_eq!(copy("{%- meta.mode = \"0600\" %}\n{%- meta.type = \"copy\" %}\n"), mode);
    }

    #[test]
    fn a_link_has_no_metadata() {
        for text in [
            "{%- meta.type = \"link\" %}\n{%- meta.mode = \"0600\" %}\n",
            "{%- meta.type = \"link\" %}\n{%- meta.gid = 1 %}\n",
            "{%- meta.owner = \"root\" %}\n{%- meta.type = \"link\" %}\n",
        ] {
            assert_eq!(
                split_meta(text).unwrap_err(),
                "line 2: meta.type = \"link\" cannot have a mode, an owner or a group",
                "{text:?}"
            );
        }
    }

    #[test]
    fn type_and_destination_values_are_checked() {
        let e = |text: &str| split_meta(text).unwrap_err();
        assert_eq!(
            e("{%- meta.type = \"hard\" %}\n"),
            "line 1: meta.type must be \"link\" or \"copy\""
        );
        assert_eq!(e("{%- meta.type = 1 %}\n"), "line 1: meta.type needs a quoted string");
        assert_eq!(
            e("{%- meta.destination == \"x\" %}\n"),
            "line 1: meta.destination is a setting; use ="
        );
        for bad in ["/etc/x", "a/../b", "a/.rustow-tmp-x", ""] {
            let got = e(&format!("{{%- meta.destination = \"{bad}\" %}}\n"));
            assert!(got.starts_with("line 1: meta.destination: "), "{bad:?} -> {got}");
        }
    }

    #[test]
    fn false_condition_is_reported() {
        let b = split_meta("{%- meta.hostname == \"pc\" %}\nx").unwrap();
        assert_eq!(b.meta.kind, None);
        assert_eq!(b.meta.failed(&host()).unwrap().to_string(), "meta.hostname == \"pc\"");
    }

    #[test]
    fn every_fact_is_compared() {
        for (fact, value) in [
            ("os", "linux"),
            ("arch", "x86_64"),
            ("family", "unix"),
            ("hostname", "laptop"),
            ("username", "me"),
        ] {
            let ok = format!("{{% meta.{fact} == \"{value}\" %}}\n");
            assert!(split_meta(&ok).unwrap().meta.failed(&host()).is_none(), "{fact}");
            let no = format!("{{% meta.{fact} == \"other\" %}}\n");
            assert!(split_meta(&no).unwrap().meta.failed(&host()).is_some(), "{fact}");
        }
    }

    #[test]
    fn no_meta_block_leaves_text_alone() {
        let t = "{%- if os == \"linux\" %}\na\n{%- endif %}\n";
        let b = split_meta(t).unwrap();
        assert_eq!((b.body, b.lines), (t, 0));
        assert_eq!(b.meta, TemplateMeta::default());
    }

    #[test]
    fn crlf_and_trailing_spaces_are_accepted() {
        let b = split_meta("{% meta.os == \"linux\" -%}  \r\nbody\r\n").unwrap();
        assert_eq!((b.body, b.lines), ("body\r\n", 1));
    }

    #[test]
    fn meta_block_may_be_the_whole_file() {
        let b = split_meta("{%- meta.uid = 0 %}").unwrap();
        assert_eq!((b.body, b.lines), ("", 1));
    }

    /// chown takes the id 4294967295 as "no change", so it is no owner or group.
    #[test]
    fn meta_ids_stop_below_the_id_that_means_no_change() {
        for key in ["uid", "gid"] {
            assert_eq!(
                split_meta(&format!("{{%- meta.{key} = 4294967295 %}}\n")).unwrap_err(),
                format!("line 1: meta.{key} 4294967295 is too large; the largest id is 4294967294")
            );
            assert!(split_meta(&format!("{{%- meta.{key} = 4294967294 %}}\n")).is_ok());
        }
    }

    #[test]
    fn owner_names_the_owner_like_template_rules() {
        let b = split_meta("{%- meta.owner = \"root\" %}\n").unwrap();
        let root = Metadata {
            owner: Some(Owner::Name("root".into())),
            ..Metadata::default()
        };
        assert_eq!(b.meta.kind, Some(TemplateType::Copy(root)));
        assert_eq!(
            split_meta("{%- meta.uid = 0 %}\n{%- meta.owner = \"root\" %}\n").unwrap_err(),
            "line 2: meta.uid and meta.owner cannot both be set"
        );
        assert_eq!(
            split_meta("{%- meta.user = \"root\" %}\n").unwrap_err(),
            "line 1: unknown meta key 'meta.user'"
        );
    }

    #[test]
    fn meta_errors_name_the_line() {
        for (text, want) in [
            ("{%- meta.color = \"red\" %}\n", "line 1: "),
            ("{%- meta.os = \"linux\" %}\n", "line 1: "),
            ("{%- meta.uid == 1 %}\n", "line 1: "),
            ("{%- meta.uid = \"root\" %}\n", "line 1: "),
            ("{%- meta.owner = 7 %}\n", "line 1: "),
            (
                "{%- meta.os == \"linux\" %}\n{%- meta.uid = 1 %}\n{%- meta.owner = \"me\" %}\n",
                "line 3: ",
            ),
            ("{%- meta.gid = 1 %}\n{%- meta.group = \"g\" %}\n", "line 2: "),
            ("{%- meta.mode = \"0600\" %}\n{%- meta.mode = \"0644\" %}\n", "line 2: "),
            ("{%- meta.os == \"linux\" %}\n{%- meta.os == \"macos\" %}\n", "line 2: "),
            ("{%- meta.mode = \"9999\" %}\n", "line 1: "),
        ] {
            let e = split_meta(text).err().unwrap_or_else(|| panic!("{text:?} must fail"));
            assert!(e.starts_with(want), "{text:?} -> {e}");
        }
    }

    #[test]
    fn render_plain_strips_block_and_offsets_error_lines() {
        let c = ctx();
        assert_eq!(
            render_plain("t", "{%- meta.os == \"linux\" %}\ne={{ vars.editor }}\n", &c).unwrap(),
            "e=nvim\n"
        );
        let e = render_plain(
            "t",
            "{%- meta.os == \"linux\" %}\n{%- meta.uid = 1 %}\n{{ missing }}\n",
            &c,
        )
        .unwrap_err();
        assert!(e.contains("line 3"), "{e}");
    }

    #[test]
    fn context_has_every_fact() {
        let h = Host {
            distro: "fedora".into(),
            class: "work".into(),
            ..host()
        };
        let c = context(&Default::default(), &h, Path::new("/h"));
        for fact in [
            Fact::Os,
            Fact::Arch,
            Fact::Family,
            Fact::Hostname,
            Fact::Username,
            Fact::Distro,
            Fact::Class,
        ] {
            assert_eq!(c[fact.name()].as_str(), Some(h.get(fact)), "{fact:?}");
            assert_eq!(Fact::parse(fact.name()), Some(fact));
        }
    }

    #[test]
    fn distro_is_the_id_of_os_release() {
        for (text, want) in [
            ("NAME=\"Fedora Linux\"\nVERSION_ID=44\nID=fedora\n", "fedora"),
            ("ID=\"arch\"\n", "arch"),
            ("ID='opensuse-leap'\r\n", "opensuse-leap"),
            ("ID=first\nID=last\n", "last"),
            ("# ID=comment\nVERSION_ID=44\nID_LIKE=debian\n", ""),
            ("", ""),
            ("ID=\"\n", "\""),
        ] {
            assert_eq!(distro_id(text), want, "{text:?}");
        }
    }
}
