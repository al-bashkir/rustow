//! `rustow.toml`: typed schema, parsed and validated once at load.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use nix::fcntl::OFlag;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fsops;
use crate::paths::RelPath;
use crate::template::{Condition, Fact, Host};

pub mod edit;

pub const CONFIG_FILE: &str = "rustow.toml";
/// Values of this machine, next to `rustow.toml`. `init` keeps it out of
/// Git, and it never deploys (`Ignore::is_reserved`).
pub const LOCAL_FILE: &str = "rustow.local.toml";
pub const SCHEMA_VERSION: u32 = 1;
/// The largest input file (`rustow.toml`, `rustow.local.toml`, `.rustowignore`,
/// `.gitignore`, os-release) that rustow reads.
pub const MAX_FILE_SIZE: u64 = 16 << 20;

/// The text of the configuration file `path` (`rustow.toml`,
/// `rustow.local.toml`, an ignore file), read with `flags`; `None` when it does not exist. Any
/// other problem, also one to open or read it, is a configuration error
/// that names the file and the cause.
pub fn read_config_file(path: &Path, flags: OFlag) -> Result<Option<String>> {
    let bytes = match fsops::read_limited(path, flags, MAX_FILE_SIZE) {
        Ok(bytes) => bytes,
        Err(e) if e.is_not_found() => return Ok(None),
        Err(e @ Error::Io { .. }) => return Err(Error::Config(e.to_string())),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8(bytes).map_err(|_| Error::Config(format!("{} is not valid UTF-8", path.display())))?;
    Ok(Some(text))
}

/// The file that an edit of the repository file `name` (`rustow.toml`,
/// `.rustowignore`) reads and replaces: the file that a symlink there
/// names, so that the symlink stays; else `root/name`.
pub fn edited_file(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    match path.is_symlink() {
        true => std::fs::canonicalize(&path).unwrap_or(path),
        false => path,
    }
}

/// Encryption backend, chosen by the outer `.age` / `.gpg` source suffix.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Age,
    Gpg,
}

impl Backend {
    pub fn suffix(self) -> &'static str {
        match self {
            Backend::Age => ".age",
            Backend::Gpg => ".gpg",
        }
    }
}

/// A user or group given by name or numeric id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Owner {
    Name(String),
    Id(u32),
}

/// Explicit file metadata of a copy, from its `[[files]]` or
/// `[[template_rules]]` entry. A template rule sets at least one field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Metadata {
    pub mode: Option<u32>,
    pub owner: Option<Owner>,
    pub group: Option<Owner>,
}

/// `defaults.mode`: how a plain home file deploys when nothing registers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultMode {
    /// `apply` links every plain home file.
    #[default]
    Symlink,
    /// `apply` makes no new link: only `rustow link <path>` does, and the state keeps it.
    Copy,
}

/// `defaults.on_conflict`: a conflict without an option on the command line.
/// The file is in Git, so it cannot choose a policy that replaces files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultConflict {
    #[default]
    Skip,
    /// Ask about each conflict; as `Skip` when nobody can answer.
    Ask,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Defaults {
    pub target: String,
    pub root_target: String,
    pub cache_dir: String,
    pub state_dir: Option<String>,
    pub create_directories: bool,
    pub fold_directories: bool,
    pub mode: DefaultMode,
    pub on_conflict: DefaultConflict,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            target: "~".into(),
            root_target: "/".into(),
            cache_dir: ".rustowcache".into(),
            state_dir: None,
            create_directories: true,
            fold_directories: true,
            mode: DefaultMode::Symlink,
            on_conflict: DefaultConflict::Skip,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GpgConfig {
    /// Full public-key fingerprints.
    pub recipients: Vec<String>,
    pub homedir: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Encryption {
    /// Default backend for new encryption.
    pub backend: Backend,
    /// Age public recipients.
    pub recipients: Vec<String>,
    /// External age identity files.
    pub identity_files: Vec<String>,
    pub gpg: GpgConfig,
}

/// `rustow.local.toml`: the values of this machine.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Local {
    /// The kind of this machine (`Fact::Class`); empty when not set.
    pub class: String,
    pub vars: serde_json::Map<String, serde_json::Value>,
}

impl Local {
    /// Loads `<repo>/rustow.local.toml`; `None` when there is none.
    pub fn load(repo: &Path) -> Result<Option<Local>> {
        let text = read_config_file(&repo.join(LOCAL_FILE), OFlag::empty())?;
        text.map(|t| from_toml(LOCAL_FILE, &t)).transpose()
    }
}

/// Parses the text of the repository file `file`.
fn from_toml<T: serde::de::DeserializeOwned>(file: &str, text: &str) -> Result<T> {
    toml_edit::de::from_str(text).map_err(|e: toml_edit::de::Error| toml_error(file, text, e.message(), e.span()))
}

/// Validated configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// True when `rustow.toml` exists.
    pub present: bool,
    pub defaults: Defaults,
    pub template_extension: String,
    pub encryption: Encryption,
    /// User variables. After `apply_host`, with the matching rules and the
    /// variables of `rustow.local.toml` merged in.
    pub vars: serde_json::Map<String, serde_json::Value>,
    /// `[[files]]`: sources registered for copy deployment in `rustow.toml`,
    /// with their metadata (empty when the entry sets none).
    pub files: BTreeMap<RelPath, Metadata>,
    /// Sources that `rustow file add` registered on this machine: the
    /// state's `files`, set by `Context::load_state`. Empty until then.
    pub added_files: BTreeSet<RelPath>,
    pub template_rules: BTreeMap<RelPath, Metadata>,
    /// `[[file_rules]]`: `fold_directories` by rule source (a file or a directory).
    pub file_rules: BTreeMap<RelPath, bool>,
    /// The `destination` of a `[[files]]`, `[[template_rules]]` or
    /// `[[file_rules]]` entry, by source: the path relative to the target
    /// root of the source's scope, in place of the source path.
    pub destinations: BTreeMap<RelPath, RelPath>,
    /// `[[global_rules]]`, in file order.
    pub global_rules: Vec<GlobalRule>,
}

/// One `[[global_rules]]` entry. When every condition holds on the host,
/// its `vars` merge over `[vars]` and its `ignore` patterns apply.
#[derive(Debug, Clone)]
pub struct GlobalRule {
    /// Position in the file, from 1.
    pub number: usize,
    /// Never empty.
    pub conditions: Vec<Condition>,
    pub vars: serde_json::Map<String, serde_json::Value>,
    /// gitignore patterns.
    pub ignore: Vec<String>,
}

impl GlobalRule {
    pub fn matches(&self, host: &Host) -> bool {
        self.conditions.iter().all(|c| host.get(c.fact) == c.value)
    }
}

/// `[[global_rules]] #2 (os == "macos", hostname == "work")`. Condition
/// values are host facts, not secrets; `vars` are never shown.
impl std::fmt::Display for GlobalRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let conditions: Vec<String> = self
            .conditions
            .iter()
            .map(|c| format!("{} == \"{}\"", c.fact.name(), c.value))
            .collect();
        write!(f, "[[global_rules]] #{} ({})", self.number, conditions.join(", "))
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            present: false,
            defaults: Defaults::default(),
            template_extension: ".tmpl".into(),
            encryption: Encryption::default(),
            vars: Default::default(),
            files: BTreeMap::new(),
            added_files: BTreeSet::new(),
            template_rules: BTreeMap::new(),
            file_rules: BTreeMap::new(),
            destinations: BTreeMap::new(),
            global_rules: Vec::new(),
        }
    }
}

impl Config {
    /// Loads `<repo>/rustow.toml`; an absent file gives the defaults.
    pub fn load(repo: &Path) -> Result<Config> {
        let path = repo.join(CONFIG_FILE);
        match read_config_file(&path, OFlag::empty())? {
            Some(text) => Config::parse(&text),
            None => Ok(Config::default()),
        }
    }

    /// Parses the text of an existing `rustow.toml`.
    pub fn parse(text: &str) -> Result<Config> {
        let raw: Raw = from_toml(CONFIG_FILE, text)?;
        check_header(&raw)?;
        let mut config = Config {
            present: true,
            defaults: raw.defaults,
            template_extension: raw.templates.extension,
            encryption: raw.encryption,
            vars: raw.vars,
            ..Config::default()
        };
        config.set_rules(raw.files, raw.template_rules, raw.file_rules)?;
        config.global_rules = parse_global_rules(raw.global_rules)?;
        Ok(config)
    }

    /// Sets `[[files]]`, `[[template_rules]]`, `[[file_rules]]` and the
    /// `destination` of their entries.
    fn set_rules(
        &mut self,
        files: Vec<RawEntry>,
        template_rules: Vec<RawTemplateRule>,
        file_rules: Vec<RawFileRule>,
    ) -> Result<()> {
        let files = parse_entries(files.into_iter().map(RawEntry::validate), "files", false)?;
        self.files = take_destinations(files, &mut self.destinations)?;
        let rules = template_rules.into_iter().map(RawTemplateRule::validate);
        let rules = parse_entries(rules, "template_rules", true)?;
        self.template_rules = take_destinations(rules, &mut self.destinations)?;
        let rules = take_destinations(parse_file_rules(file_rules)?, &mut self.destinations)?;
        self.file_rules = (rules.into_iter())
            .filter_map(|(source, fold)| Some((source, fold?)))
            .collect();
        Ok(())
    }

    /// The metadata of `path` when `[[files]]` or `rustow file add` registers
    /// it for copy deployment. A `rustow file add` registration has none.
    pub fn registration(&self, path: &RelPath) -> Option<Metadata> {
        self.files
            .get(path)
            .cloned()
            .or_else(|| self.added_files.contains(path).then(Metadata::default))
    }

    /// The metadata of the `[[template_rules]]` entry of `path`, which makes
    /// the template a copy. An entry with only a destination has none.
    pub fn template_meta(&self, path: &RelPath) -> Option<&Metadata> {
        self.template_rules.get(path).filter(|m| **m != Metadata::default())
    }

    /// Merges the `vars` of each `[[global_rules]]` entry that matches
    /// `host` over `vars`, in file order: a later rule wins. `local`, the
    /// variables of `rustow.local.toml`, wins over all of them.
    pub fn apply_host(&mut self, host: &Host, local: &serde_json::Map<String, serde_json::Value>) {
        for rule in self.global_rules.iter().filter(|r| r.matches(host)) {
            merge(&mut self.vars, &rule.vars);
        }
        merge(&mut self.vars, local);
    }
}

/// Tables merge key by key; any other value replaces.
fn merge(base: &mut serde_json::Map<String, serde_json::Value>, top: &serde_json::Map<String, serde_json::Value>) {
    for (key, value) in top {
        match (base.get_mut(key), value) {
            (Some(serde_json::Value::Object(b)), serde_json::Value::Object(t)) => merge(b, t),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

fn parse_global_rules(raw: Vec<RawGlobalRule>) -> Result<Vec<GlobalRule>> {
    raw.into_iter()
        .enumerate()
        .map(|(i, r)| {
            let conditions: Vec<Condition> = [
                (Fact::Os, r.os),
                (Fact::Arch, r.arch),
                (Fact::Family, r.family),
                (Fact::Hostname, r.hostname),
                (Fact::Username, r.username),
                (Fact::Distro, r.distro),
                (Fact::Class, r.class),
            ]
            .into_iter()
            .filter_map(|(fact, value)| Some(Condition { fact, value: value? }))
            .collect();
            if conditions.is_empty() {
                return Err(invalid(&format!(
                    "[[global_rules]] #{}: set at least one condition: os, arch, family, hostname, username, distro, class",
                    i + 1
                )));
            }
            Ok(GlobalRule {
                number: i + 1,
                conditions,
                vars: r.vars,
                ignore: r.ignore,
            })
        })
        .collect()
}

/// Checks the schema version, template engine and template extension.
fn check_header(raw: &Raw) -> Result<()> {
    match raw.version {
        Some(SCHEMA_VERSION) => {}
        Some(v) => {
            return Err(invalid(&format!(
                "unsupported schema version {v}; this rustow supports version {SCHEMA_VERSION}"
            )));
        }
        None => return Err(invalid(&format!("missing 'version = {SCHEMA_VERSION}'"))),
    }
    if raw.templates.engine != "minijinja" {
        return Err(invalid(&format!(
            "unsupported template engine '{}'; only \"minijinja\" is available",
            raw.templates.engine
        )));
    }
    validate_extension(&raw.templates.extension)
}

/// The value of an entry and its `destination`.
type Moved<T> = (T, Option<RelPath>);

/// The sources of one entry with its value, or the error in it.
type Parsed<T> = std::result::Result<(Vec<RelPath>, Moved<T>), String>;

/// The validated `[[files]]` or `[[template_rules]]` entries (`table`) by
/// source. With `need_meta`, each entry must set at least one of mode,
/// owner, group and destination.
fn parse_entries(
    raw: impl Iterator<Item = Parsed<Metadata>>,
    table: &str,
    need_meta: bool,
) -> Result<BTreeMap<RelPath, Moved<Metadata>>> {
    let entries = raw.map(|r| {
        let (paths, (meta, dest)) = r?;
        if need_meta && meta == Metadata::default() && dest.is_none() {
            return Err(format!("'{}' sets none of mode, owner, group or destination", paths[0]));
        }
        Ok((paths, (meta, dest)))
    });
    by_source(entries, table)
}

fn parse_file_rules(raw: Vec<RawFileRule>) -> Result<BTreeMap<RelPath, Moved<Option<bool>>>> {
    let rules = raw.into_iter().map(|r| {
        if r.fold_directories.is_none() && r.destination.is_none() {
            return Err("set fold_directories or destination".into());
        }
        let (paths, dest) = entry_sources(r.source, r.sources, r.destination)?;
        Ok((paths, (r.fold_directories, dest)))
    });
    by_source(rules, "file_rules")
}

/// Moves the destination of each entry to `out`; one source has at most one.
fn take_destinations<T>(
    entries: BTreeMap<RelPath, Moved<T>>,
    out: &mut BTreeMap<RelPath, RelPath>,
) -> Result<BTreeMap<RelPath, T>> {
    (entries.into_iter())
        .map(|(source, (value, dest))| {
            if let Some(dest) = dest
                && out.insert(source.clone(), dest).is_some()
            {
                return Err(invalid(&format!("'{source}' has a destination in more than one entry")));
            }
            Ok((source, value))
        })
        .collect()
}

/// The sources of a rule entry and the `destination` of its one `source`.
fn entry_sources(
    source: Option<String>,
    sources: Option<Vec<String>>,
    destination: Option<String>,
) -> std::result::Result<(Vec<RelPath>, Option<RelPath>), String> {
    if sources.is_some() && destination.is_some() {
        return Err("destination needs source, not sources".into());
    }
    let paths = rule_sources(source, sources)?;
    Ok((paths, destination.as_deref().map(parse_destination).transpose()?))
}

/// A `destination` (also `meta.destination`): relative to the target
/// root, and with no component that a temporary file of rustow could have.
pub fn parse_destination(text: &str) -> std::result::Result<RelPath, String> {
    let dest = RelPath::parse(text).map_err(|e| format!("destination: {e}"))?;
    if dest.components().any(|c| c.starts_with(fsops::TEMP_PREFIX)) {
        return Err(format!(
            "destination: '{dest}' uses the reserved prefix {}",
            fsops::TEMP_PREFIX
        ));
    }
    Ok(dest)
}

/// One value per source of the entries of `table`: an entry with several
/// sources gives each the same value. A source in two entries is an error.
fn by_source<T: Clone>(
    entries: impl Iterator<Item = std::result::Result<(Vec<RelPath>, T), String>>,
    table: &str,
) -> Result<BTreeMap<RelPath, T>> {
    let mut out = BTreeMap::new();
    for (i, entry) in entries.enumerate() {
        let (paths, value) = entry.map_err(|e| invalid(&format!("{table}[{i}]: {e}")))?;
        for path in paths {
            if out.insert(path.clone(), value.clone()).is_some() {
                return Err(invalid(&format!("duplicate [[{table}]] entry for '{path}'")));
            }
        }
    }
    Ok(out)
}

/// The sources of a rule entry: `source` or a non-empty `sources`, never both.
fn rule_sources(source: Option<String>, sources: Option<Vec<String>>) -> std::result::Result<Vec<RelPath>, String> {
    match (source, sources) {
        (Some(_), Some(_)) => Err("set either source or sources, not both".into()),
        (None, None) => Err("set source or sources".into()),
        (Some(s), None) => Ok(vec![RelPath::parse(&s).map_err(|e| format!("source: {e}"))?]),
        (None, Some(list)) if list.is_empty() => Err("sources is empty".into()),
        (None, Some(list)) => (list.iter().enumerate())
            .map(|(j, s)| RelPath::parse(s).map_err(|e| format!("sources[{j}]: {e}")))
            .collect(),
    }
}

fn invalid(msg: &str) -> Error {
    Error::Config(format!("{CONFIG_FILE}: {msg}"))
}

/// A TOML error of `file` as line, column and key path. Never the source line or a
/// value: values, `[vars]` above all, may be secrets (spec §14.4).
pub(crate) fn toml_error(file: &str, text: &str, message: &str, span: Option<Range<usize>>) -> Error {
    let Some(span) = span.filter(|s| text.is_char_boundary(s.start)) else {
        return Error::Config(format!("{file}: {}", without_value(text, message, None)));
    };
    let before = &text[..span.start];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.matches('\n').count() + 1;
    let column = before[line_start..].chars().count() + 1;
    let key = key_at(text, span.start, line_start).map_or_else(String::new, |k| format!(", key {k}"));
    let what = without_value(text, message, Some(span));
    Error::Config(format!("{file}: line {line}, column {column}{key}: {what}"))
}

/// The message minus the value that serde puts after "invalid type:",
/// "invalid value:" or "unknown variant"; a duplicate key gets its name.
fn without_value(text: &str, message: &str, span: Option<Range<usize>>) -> String {
    if message == "duplicate key"
        && let Some(key) = span.and_then(|s| text.get(s))
    {
        return format!("duplicate key `{key}`");
    }
    let Some(head) = ["invalid type", "invalid value", "unknown variant"]
        .into_iter()
        .find(|h| message.starts_with(h))
    else {
        return message.to_owned();
    };
    let expected = message.rfind(", expected ").map_or("", |i| &message[i..]);
    format!("{head}{expected}")
}

/// Path of the last key, table header or array element that starts at or
/// before `pos`: anywhere in a document that parses (a schema error), else
/// on the error line of the text before the syntax error.
fn key_at(text: &str, pos: usize, line_start: usize) -> Option<String> {
    let (doc, min) = match toml_edit::Document::parse(text) {
        Ok(doc) => (doc, 0),
        Err(_) => (toml_edit::Document::parse(&text[..pos]).ok()?, line_start),
    };
    let mut best = None;
    walk_table(doc.as_table(), "", pos, &mut best);
    best.filter(|(start, _)| *start >= min).map(|(_, path)| path)
}

type Found = Option<(usize, String)>;

/// Keeps the candidate that starts last at or before `pos`. No two
/// candidates (keys, array elements) start at the same offset.
fn consider(start: Option<usize>, path: &str, pos: usize, best: &mut Found) {
    if let Some(s) = start.filter(|s| *s <= pos) {
        *best = best.take().max(Some((s, path.to_owned())));
    }
}

fn walk_table(table: &dyn toml_edit::TableLike, path: &str, pos: usize, best: &mut Found) {
    for (key, item) in table.iter() {
        let sub = if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        };
        consider(
            table.key(key).and_then(toml_edit::Key::span).map(|s| s.start),
            &sub,
            pos,
            best,
        );
        walk_item(item, &sub, pos, best);
    }
}

fn walk_item(item: &toml_edit::Item, path: &str, pos: usize, best: &mut Found) {
    match item {
        toml_edit::Item::Table(t) => walk_table(t, path, pos, best),
        toml_edit::Item::ArrayOfTables(tables) => {
            for (i, t) in tables.iter().enumerate() {
                let sub = format!("{path}[{i}]");
                consider(t.span().map(|s| s.start), &sub, pos, best);
                walk_table(t, &sub, pos, best);
            }
        }
        toml_edit::Item::Value(v) => walk_value(v, path, pos, best),
        toml_edit::Item::None => {}
    }
}

fn walk_value(value: &toml_edit::Value, path: &str, pos: usize, best: &mut Found) {
    match value {
        toml_edit::Value::InlineTable(t) => walk_table(t, path, pos, best),
        toml_edit::Value::Array(values) => {
            for (i, v) in values.iter().enumerate() {
                let sub = format!("{path}[{i}]");
                consider(v.span().map(|s| s.start), &sub, pos, best);
                walk_value(v, &sub, pos, best);
            }
        }
        _ => {}
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    version: Option<u32>,
    #[serde(default)]
    defaults: Defaults,
    #[serde(default)]
    templates: RawTemplates,
    #[serde(default)]
    encryption: Encryption,
    #[serde(default)]
    vars: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    files: Vec<RawEntry>,
    #[serde(default)]
    template_rules: Vec<RawTemplateRule>,
    #[serde(default)]
    file_rules: Vec<RawFileRule>,
    #[serde(default)]
    global_rules: Vec<RawGlobalRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGlobalRule {
    os: Option<String>,
    arch: Option<String>,
    family: Option<String>,
    hostname: Option<String>,
    username: Option<String>,
    distro: Option<String>,
    class: Option<String>,
    #[serde(default)]
    vars: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    ignore: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFileRule {
    source: Option<String>,
    sources: Option<Vec<String>>,
    fold_directories: Option<bool>,
    destination: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawTemplates {
    extension: String,
    engine: String,
}

impl Default for RawTemplates {
    fn default() -> Self {
        RawTemplates {
            extension: ".tmpl".into(),
            engine: "minijinja".into(),
        }
    }
}

/// One `[[files]]` entry.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    source: String,
    mode: Option<String>,
    owner: Option<String>,
    group: Option<String>,
    destination: Option<String>,
}

/// One `[[template_rules]]` entry.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTemplateRule {
    source: Option<String>,
    sources: Option<Vec<String>>,
    mode: Option<String>,
    owner: Option<String>,
    group: Option<String>,
    destination: Option<String>,
}

impl RawEntry {
    fn validate(self) -> Parsed<Metadata> {
        let path = RelPath::parse(&self.source).map_err(|e| format!("source: {e}"))?;
        let meta = metadata(self.mode, self.owner, self.group)?;
        let dest = self.destination.as_deref().map(parse_destination).transpose()?;
        Ok((vec![path], (meta, dest)))
    }
}

impl RawTemplateRule {
    fn validate(self) -> Parsed<Metadata> {
        let (paths, dest) = entry_sources(self.source, self.sources, self.destination)?;
        Ok((paths, (metadata(self.mode, self.owner, self.group)?, dest)))
    }
}

fn metadata(
    mode: Option<String>,
    owner: Option<String>,
    group: Option<String>,
) -> std::result::Result<Metadata, String> {
    Ok(Metadata {
        mode: mode.as_deref().map(parse_mode).transpose()?,
        owner: owner.as_deref().map(|o| parse_owner("owner", o)).transpose()?,
        group: group.as_deref().map(|g| parse_owner("group", g)).transpose()?,
    })
}

/// True when `mode` holds only permission bits (0777): no setuid, setgid
/// or sticky bit. The configuration and the sudo helper accept no other.
pub(crate) fn mode_bits_ok(mode: u32) -> bool {
    mode & !0o777 == 0
}

/// Parses an octal permission string such as "0600". Special bits
/// (setuid, setgid, sticky) are rejected: dotfiles never need them.
pub(crate) fn parse_mode(text: &str) -> std::result::Result<u32, String> {
    let bad = || format!("mode \"{text}\" must be 3 or 4 octal digits no greater than 0777, e.g. \"0600\"");
    // from_str_radix alone would accept a sign.
    if !(3..=4).contains(&text.len()) || !text.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return Err(bad());
    }
    let mode = u32::from_str_radix(text, 8).map_err(|_| bad())?;
    if !mode_bits_ok(mode) {
        return Err(bad());
    }
    if mode & 0o400 == 0 {
        return Err(format!(
            "mode \"{text}\" lacks owner read (0400); rustow must read the deployed file to detect changes"
        ));
    }
    Ok(mode)
}

pub(crate) fn parse_owner(field: &str, text: &str) -> std::result::Result<Owner, String> {
    if text.is_empty() || text.contains([':', '/']) || text.chars().any(char::is_whitespace) {
        return Err(format!("{field} \"{text}\" is not a valid user or group name"));
    }
    match text.parse::<u32>() {
        Ok(id) => owner_id(id).ok_or_else(|| format!("{field} \"{text}\" is too large; {LARGEST_ID}")),
        Err(_) => Ok(Owner::Name(text.to_owned())),
    }
}

/// The end of the message for an id that `owner_id` refuses.
pub(crate) const LARGEST_ID: &str = "the largest id is 4294967294";

/// The owner or group with the numeric `id`. chown takes 4294967295
/// ((uid_t)-1) as "no change", so that id is none.
pub(crate) fn owner_id(id: u32) -> Option<Owner> {
    (id != u32::MAX).then_some(Owner::Id(id))
}

fn validate_extension(ext: &str) -> Result<()> {
    let ok = ext.len() > 1
        && ext.starts_with('.')
        && !ext.contains('/')
        && ![Backend::Age, Backend::Gpg].iter().any(|b| ext.ends_with(b.suffix()));
    if ok {
        Ok(())
    } else {
        Err(invalid(&format!(
            "template extension \"{ext}\" must start with '.', contain no '/', and not end with .age or .gpg"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC_EXAMPLE: &str = r#"
version = 1

[defaults]
target = "~"
cache_dir = ".rustowcache"
state_dir = "~/.local/state/rustow"
create_directories = true

[templates]
extension = ".tmpl"
engine = "minijinja"

# Default backend for new encryption: "age" or "gpg".
[encryption]
backend = "age"
recipients = []
identity_files = ["~/.config/rustow/age/identity.txt"]

[encryption.gpg]
recipients = []
homedir = "~/.gnupg"

[vars]
editor = "nvim"
shell = "zsh"

[vars.git]
user_name = "Example User"
user_email = "user@example.com"

[[files]]
source = ".config/example/settings.json"

[[files]]
source = ".config/git/ignore"

[[files]]
source = ".ssh/private.conf.age"

[[template_rules]]
source = ".ssh/config.tmpl"
mode = "0600"

[[template_rules]]
source = "rustowroot/etc/example/config.conf.tmpl"
mode = "0640"
owner = "root"
group = "root"
"#;

    fn err(text: &str) -> String {
        Config::parse(text).unwrap_err().to_string()
    }

    fn rule_mode(mode: &str) -> Result<Config> {
        Config::parse(&format!(
            "version = 1\n[[template_rules]]\nsource = \"a.tmpl\"\nmode = \"{mode}\"\n"
        ))
    }

    #[test]
    fn empty_config_is_default() {
        let dir = std::env::temp_dir().join("rustow-no-such-dir-for-config-test");
        let cfg = Config::load(&dir).unwrap();
        assert!(!cfg.present);
        assert_eq!(cfg.defaults.cache_dir, ".rustowcache");
        assert_eq!(cfg.template_extension, ".tmpl");
        assert!(cfg.files.is_empty());
    }

    #[test]
    fn example_config_from_spec_parses() {
        let cfg = Config::parse(SPEC_EXAMPLE).unwrap();
        assert!(cfg.present);
        assert_eq!(cfg.vars["git"]["user_name"], "Example User");
        assert_eq!(cfg.files.len(), 3);
        assert!(
            cfg.files
                .contains_key(&RelPath::parse(".ssh/private.conf.age").unwrap())
        );
        let root = &cfg.template_rules[&RelPath::parse("rustowroot/etc/example/config.conf.tmpl").unwrap()];
        assert_eq!(root.mode, Some(0o640));
        assert_eq!(root.owner, Some(Owner::Name("root".into())));
        assert_eq!(cfg.encryption.backend, Backend::Age);
        assert_eq!(cfg.encryption.gpg.homedir.as_deref(), Some("~/.gnupg"));
        assert_eq!(cfg.defaults.state_dir.as_deref(), Some("~/.local/state/rustow"));
    }

    #[test]
    fn unknown_key_rejected() {
        let e = err("version = 1\n[defaults]\nfoo = 1\n");
        assert!(e.contains("foo"), "{e}");
        let e = err("version = 1\ncolour = true\n");
        assert!(e.contains("colour"), "{e}");
    }

    #[test]
    fn version_2_rejected() {
        let e = err("version = 2\n");
        assert!(e.contains("version 2"), "{e}");
    }

    #[test]
    fn missing_version_rejected() {
        let e = err("[defaults]\ntarget = \"~\"\n");
        assert!(e.contains("version"), "{e}");
    }

    #[test]
    fn malformed_toml_rejected() {
        let e = err("version = 1\n[defaults\n");
        assert!(e.contains("rustow.toml"), "{e}");
    }

    #[test]
    fn toml_errors_give_place_and_key_but_no_value() {
        for (text, want) in [
            (
                "version = 1\n[vars]\nt = \"S3CRET\" extra\n",
                "line 3, column 14, key vars.t: unexpected key or value, expected newline, `#`",
            ),
            (
                "version = 1\n[vars]\nt = \"S3CRET\"\nt = \"S3CRET\"\n",
                "line 4, column 1: duplicate key `t`",
            ),
            (
                "version = 1\n[defaults]\ntarget = 5\n",
                "line 3, column 10, key defaults.target: invalid type, expected a string",
            ),
            (
                "version = 1\n[encryption]\nbackend = \"S3CRET\"\n",
                "line 3, column 11, key encryption.backend: unknown variant, expected `age` or `gpg`",
            ),
            (
                "version = 1\n[[files]]\nsource = \"a\"\n[[files]]\n",
                "line 4, column 1, key files[1]: missing field `source`",
            ),
            (
                "version = 1\nfiles = [{ source = \"a\" }, { source = [\"S3CRET\"] }]\n",
                "line 2, column 39, key files[1].source: invalid type, expected a string",
            ),
            (
                "version = 1\n[defaults]\nfoo = \"S3CRET\"\n",
                "line 3, column 1, key defaults.foo: unknown field `foo`",
            ),
        ] {
            let e = err(text);
            assert!(e.starts_with(&format!("rustow.toml: {want}")), "{text}\n{e}");
            assert!(!e.contains("S3CRET") && !e.contains('\n'), "{text}\n{e}");
        }
    }

    #[test]
    fn engine_other_than_minijinja_rejected() {
        let e = err("version = 1\n[templates]\nengine = \"tera\"\n");
        assert!(e.contains("tera"), "{e}");
    }

    #[test]
    fn mode_parses_octal() {
        let p = |m| rule_mode(m).unwrap().template_rules.values().next().unwrap().mode;
        assert_eq!(p("0600"), Some(0o600));
        assert_eq!(p("644"), Some(0o644));
        assert_eq!(p("0755"), Some(0o755));
        assert_eq!(p("0777"), Some(0o777), "the highest mode without special bits");
    }

    #[test]
    fn mode_rejects_bad_values() {
        for bad in ["0999", "04755", "rwx", "", "07777", "+64", "+644", "0200", "044"] {
            let e = rule_mode(bad).unwrap_err().to_string();
            assert!(e.contains("mode"), "{bad}: {e}");
        }
        let e = rule_mode("0200").unwrap_err().to_string();
        assert!(e.contains("owner read") && e.contains("detect changes"), "{e}");
    }

    #[test]
    fn owner_numeric_is_id() {
        let cfg =
            Config::parse("version = 1\n[[template_rules]]\nsource = \"a.tmpl\"\nowner = \"0\"\ngroup = \"wheel\"\n")
                .unwrap();
        let m = cfg.template_rules.values().next().unwrap();
        assert_eq!(m.owner, Some(Owner::Id(0)));
        assert_eq!(m.group, Some(Owner::Name("wheel".into())));
        assert_eq!(m.mode, None);
    }

    #[test]
    fn owner_and_group_reject_empty_and_separator_names() {
        for (field, bad) in [("owner", ""), ("owner", "a:b"), ("group", "a/b"), ("group", "a b")] {
            let e = err(&format!(
                "version = 1\n[[template_rules]]\nsource = \"a.tmpl\"\n{field} = \"{bad}\"\n"
            ));
            assert!(
                e.contains(&format!("{field} \"{bad}\" is not a valid user or group name")),
                "{e}"
            );
        }
    }

    /// chown takes the id 4294967295 as "no change", so it is no owner or group.
    #[test]
    fn owner_and_group_reject_the_id_that_means_no_change() {
        for field in ["owner", "group"] {
            let text = |id: &str| format!("version = 1\n[[files]]\nsource = \"a\"\n{field} = \"{id}\"\n");
            let e = err(&text("4294967295"));
            assert!(
                e.contains(&format!(
                    "{field} \"4294967295\" is too large; the largest id is 4294967294"
                )),
                "{e}"
            );
            assert!(Config::parse(&text("4294967294")).is_ok());
        }
    }

    /// A `[[files]]` entry takes the keys of a template rule, but needs none of them.
    #[test]
    fn files_entries_take_optional_metadata() {
        let c = Config::parse(
            "version = 1\n[[files]]\nsource = \"a\"\n\
             [[files]]\nsource = \"b\"\nmode = \"0600\"\nowner = \"0\"\ngroup = \"wheel\"\n",
        )
        .unwrap();
        assert_eq!(c.files[&RelPath::parse("a").unwrap()], Metadata::default());
        let want = Metadata {
            mode: Some(0o600),
            owner: Some(Owner::Id(0)),
            group: Some(Owner::Name("wheel".into())),
        };
        assert_eq!(c.files[&RelPath::parse("b").unwrap()], want);
        let e = err("version = 1\n[[files]]\nsource = \"a\"\nmode = \"0200\"\n");
        assert!(e.contains("files[0]: mode \"0200\" lacks owner read"), "{e}");
    }

    #[test]
    fn template_rule_without_metadata_rejected() {
        let e = err("version = 1\n[[template_rules]]\nsource = \"a.tmpl\"\n");
        assert!(e.contains("a.tmpl"), "{e}");
    }

    #[test]
    fn duplicate_entries_rejected() {
        let e = err("version = 1\n[[files]]\nsource = \"a\"\n[[files]]\nsource = \"./a\"\n");
        assert!(e.contains("duplicate"), "{e}");
        let e = err(
            "version = 1\n[[template_rules]]\nsource = \"a.tmpl\"\nmode = \"0600\"\n[[template_rules]]\nsource = \"a.tmpl\"\nmode = \"0644\"\n",
        );
        assert!(e.contains("duplicate"), "{e}");
    }

    #[test]
    fn invalid_source_path_rejected() {
        let e = err("version = 1\n[[files]]\nsource = \"../x\"\n");
        assert!(e.contains("files"), "{e}");
    }

    #[test]
    fn extension_rules() {
        for bad in ["tmpl", ".", ".age", ".gpg", ".tmpl.age", ".a/b"] {
            let e = err(&format!("version = 1\n[templates]\nextension = \"{bad}\"\n"));
            assert!(e.contains("extension"), "{bad}: {e}");
        }
        let cfg = Config::parse("version = 1\n[templates]\nextension = \".j2\"\n").unwrap();
        assert_eq!(cfg.template_extension, ".j2");
    }

    #[test]
    fn backend_defaults_to_age_and_accepts_gpg() {
        assert_eq!(Config::parse("version = 1\n").unwrap().encryption.backend, Backend::Age);
        let cfg = Config::parse("version = 1\n[encryption]\nbackend = \"gpg\"\n").unwrap();
        assert_eq!(cfg.encryption.backend, Backend::Gpg);
        let e = err("version = 1\n[encryption]\nbackend = \"pgp\"\n");
        assert!(e.contains("encryption.backend") && !e.contains("pgp"), "{e}");
    }

    /// Every condition of a rule must hold; the name lists them all.
    #[test]
    fn global_rule_vars_need_every_condition() {
        let text = "version = 1\n[vars]\nu = \"base\"\n\
                    [[global_rules]]\nhostname = \"work\"\nusername = \"al\"\nvars = { u = \"work\" }\n";
        let host = |hostname: &str, username: &str| Host {
            os: "linux".into(),
            arch: "x86_64".into(),
            family: "unix".into(),
            hostname: hostname.into(),
            username: username.into(),
            ..Host::default()
        };
        for (h, want) in [
            (host("work", "al"), "work"),
            (host("work", "bo"), "base"),
            (host("home", "al"), "base"),
        ] {
            let mut cfg = Config::parse(text).unwrap();
            cfg.apply_host(&h, &Default::default());
            assert_eq!(cfg.vars["u"], want, "{h:?}");
        }
        let cfg = Config::parse(text).unwrap();
        assert_eq!(
            cfg.global_rules[0].to_string(),
            "[[global_rules]] #1 (hostname == \"work\", username == \"al\")"
        );
    }

    #[test]
    fn file_rules_parse_into_a_map() {
        let c = Config::parse(
            "version = 1\n[[file_rules]]\nsource = \".config/nvim\"\nfold_directories = false\n\
             [[file_rules]]\nsource = \".config/a/b.txt\"\nfold_directories = true\n",
        )
        .unwrap();
        assert_eq!(c.file_rules.get(&RelPath::parse(".config/nvim").unwrap()), Some(&false));
        assert_eq!(
            c.file_rules.get(&RelPath::parse(".config/a/b.txt").unwrap()),
            Some(&true)
        );
    }

    #[test]
    fn file_rules_duplicate_source_is_an_error() {
        let e = Config::parse(
            "version = 1\n[[file_rules]]\nsource = \"a\"\nfold_directories = false\n\
             [[file_rules]]\nsource = \"a\"\nfold_directories = true\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("duplicate [[file_rules]] entry for 'a'"), "{e}");
    }

    /// One rule entry with `sources` acts as one entry per source, with the same settings.
    #[test]
    fn rules_take_a_list_of_sources() {
        let c = Config::parse(
            "version = 1\n[[file_rules]]\nsources = [\"a\", \"b/c\"]\nfold_directories = false\n\
             [[template_rules]]\nsources = [\"x.tmpl\", \"y.tmpl\"]\nmode = \"0600\"\n",
        )
        .unwrap();
        let rel = |p| RelPath::parse(p).unwrap();
        assert_eq!(c.file_rules, BTreeMap::from([(rel("a"), false), (rel("b/c"), false)]));
        let meta = Metadata {
            mode: Some(0o600),
            ..Metadata::default()
        };
        assert_eq!(
            c.template_rules,
            BTreeMap::from([(rel("x.tmpl"), meta.clone()), (rel("y.tmpl"), meta)])
        );
    }

    #[test]
    fn rules_need_exactly_one_of_source_and_sources() {
        let both = "source = \"a\"\nsources = [\"b\"]\n";
        let cases = [
            (both, "set either source or sources, not both"),
            ("", "set source or sources"),
            ("sources = []\n", "sources is empty"),
        ];
        for (keys, want) in cases {
            let e = err(&format!(
                "version = 1\n[[file_rules]]\n{keys}fold_directories = false\n"
            ));
            assert!(e.contains(&format!("file_rules[0]: {want}")), "{e}");
            let e = err(&format!("version = 1\n[[template_rules]]\n{keys}mode = \"0600\"\n"));
            assert!(e.contains(&format!("template_rules[0]: {want}")), "{e}");
        }
        let e = err("version = 1\n[[file_rules]]\nsources = [\"a\", \"../x\"]\nfold_directories = false\n");
        assert!(e.contains("file_rules[0]: sources[1]:"), "{e}");
        let e = err("version = 1\n[[template_rules]]\nsources = [\"a.tmpl\", \"./a.tmpl\"]\nmode = \"0600\"\n");
        assert!(e.contains("duplicate [[template_rules]] entry for 'a.tmpl'"), "{e}");
        let e = err("version = 1\n[[files]]\nsources = [\"a\"]\n");
        assert!(e.contains("unknown field `sources`"), "{e}");
    }

    /// Each table takes `destination` next to one `source`; it alone is
    /// enough for a rule, and it sets no metadata or fold rule.
    #[test]
    fn destination_moves_one_source() {
        let c = Config::parse(
            "version = 1\n[[files]]\nsource = \"a\"\ndestination = \".local/bin/a\"\n\
             [[template_rules]]\nsource = \"t.tmpl\"\ndestination = \"x/t\"\n\
             [[file_rules]]\nsource = \"l\"\ndestination = \"./y//l\"\n",
        )
        .unwrap();
        let rel = |p| RelPath::parse(p).unwrap();
        let want = [("a", ".local/bin/a"), ("l", "y/l"), ("t.tmpl", "x/t")].map(|(s, d)| (rel(s), rel(d)));
        assert_eq!(c.destinations, BTreeMap::from(want));
        assert_eq!(c.files[&rel("a")], Metadata::default());
        assert_eq!(c.template_rules[&rel("t.tmpl")], Metadata::default());
        assert!(c.file_rules.is_empty(), "a destination alone sets no fold rule");
    }

    #[test]
    fn destination_errors() {
        let cases = [
            (
                "[[file_rules]]\nsources = [\"a\"]\ndestination = \"b\"\n",
                "file_rules[0]: destination needs source, not sources",
            ),
            (
                "[[template_rules]]\nsources = [\"a.tmpl\"]\nmode = \"0600\"\ndestination = \"b\"\n",
                "template_rules[0]: destination needs source, not sources",
            ),
            (
                "[[files]]\nsource = \"a\"\ndestination = \"/etc/a\"\n",
                "files[0]: destination: invalid path '/etc/a'",
            ),
            (
                "[[files]]\nsource = \"a\"\ndestination = \"x/../a\"\n",
                "files[0]: destination: invalid path",
            ),
            (
                "[[files]]\nsource = \"a\"\ndestination = \"x/.rustow-tmp-a\"\n",
                "files[0]: destination: 'x/.rustow-tmp-a' uses the reserved prefix .rustow-tmp-",
            ),
            (
                "[[files]]\nsource = \"a\"\ndestination = \"b\"\n[[file_rules]]\nsource = \"a\"\ndestination = \"c\"\n",
                "'a' has a destination in more than one entry",
            ),
            (
                "[[file_rules]]\nsource = \"a\"\n",
                "file_rules[0]: set fold_directories or destination",
            ),
            (
                "[[template_rules]]\nsource = \"a.tmpl\"\n",
                "'a.tmpl' sets none of mode, owner, group or destination",
            ),
        ];
        for (text, want) in cases {
            let e = err(&format!("version = 1\n{text}"));
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn file_rules_need_fold_directories_and_reject_unknown_keys() {
        assert!(
            Config::parse("version = 1\n[[file_rules]]\nsource = \"a\"\nfold_directories = false\nmode = \"0600\"\n")
                .is_err()
        );
    }
}
