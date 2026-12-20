//! `rustow import`: puts existing files into the repository. This module
//! finds the repository path of each file, checks all of them and writes
//! the repository copies. `app::import_cmd` then deploys them with the
//! normal planner and executor, which replace the originals.

use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;

use crate::cli::ImportArgs;
use crate::config::{DefaultMode, Metadata};
use crate::error::{Error, Result};
use crate::execute::{Action, ItemReport};
use crate::fsops::{self, FileMeta};
use crate::hash::Hash;
use crate::ignore::{IGNORE_FILE, ROOT_DIR};
use crate::paths::{RelPath, Scope, normalize};
use crate::plan;
use crate::repo::{Context, Env};
use crate::report::shown;
use crate::source::{self, Discovery, Mode, Source};
use crate::state::{Registration, State};
use crate::template;

const REPLACED: &str = "original replaced by a link";
const IN_PLACE: &str = "original left in place";
const LINKED: &str = "already a link to the repository";
/// The start of the line that keeps the mode of an imported template.
const MODE_LINE: &str = "{%- meta.mode = \"";

/// What an import makes of the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Link,
    Copy,
    Template,
}

/// The kind that the flags ask for, else the one that the scope and
/// `defaults.mode` give. A system file is always a copy.
fn kind(args: &ImportArgs, scope: Scope, default: DefaultMode) -> Result<Kind> {
    if args.template {
        return Ok(Kind::Template);
    }
    match (args.link, args.copy, scope) {
        (true, _, Scope::Root) => Err(Error::Usage(
            "system files deploy only as copies; import them without --link".into(),
        )),
        (true, _, Scope::Home) => Ok(Kind::Link),
        (_, true, _) | (_, _, Scope::Root) => Ok(Kind::Copy),
        _ => Ok(match default {
            DefaultMode::Symlink => Kind::Link,
            DefaultMode::Copy => Kind::Copy,
        }),
    }
}

/// One file to import, checked.
pub struct Import {
    /// The source that the repository copy will be.
    pub source: Source,
    /// The original file.
    from: PathBuf,
    /// The text of a new template; any other copy has the content of the original.
    text: Option<String>,
    /// Hash and length of the repository copy.
    hash: Hash,
    len: u64,
    /// Mode of the original.
    mode: u32,
    /// The repository copy is there already, with the same content: an
    /// earlier import wrote it and did not finish.
    exists: bool,
    /// The original is a link to the repository copy already.
    linked: bool,
}

/// What `check` accepted.
#[derive(Default)]
pub struct Batch {
    pub imports: Vec<Import>,
    /// Files that are imported already.
    pub done: Vec<ItemReport>,
}

/// Checks every path, before anything is written.
pub fn check(ctx: &Context, env: &Env, state: &State, discovery: &Discovery, args: &ImportArgs) -> Result<Batch> {
    let mut batch = Batch::default();
    for arg in &args.paths {
        let (scope, rel) = locate(ctx, env, arg)?;
        let dest = ctx.target_root(scope).join(rel.as_path());
        if let Some(report) = imported(state, args, &dest)? {
            batch.done.push(report);
            continue;
        }
        let import = check_new(ctx, args, scope, rel, &dest)?;
        if batch.imports.iter().all(|i| i.source.path != import.source.path) {
            batch.imports.push(import);
        }
    }
    check_collisions(ctx, discovery, &batch.imports)?;
    Ok(batch)
}

/// Checks the file `dest`, which has no record: `rel` below the target of `scope`.
fn check_new(ctx: &Context, args: &ImportArgs, scope: Scope, rel: RelPath, dest: &Path) -> Result<Import> {
    let kind = kind(args, scope, ctx.config.defaults.mode)?;
    let path = repo_path(ctx, kind, scope, rel)?;
    match check_linked(ctx, kind, scope, &path, dest)? {
        Some(import) => Ok(import),
        None => check_file(ctx, kind, scope, path, dest, dest.to_path_buf()),
    }
}

/// The repository path that deploys to `rel` below the target of `scope`.
fn repo_path(ctx: &Context, kind: Kind, scope: Scope, rel: RelPath) -> Result<RelPath> {
    let rel = match kind {
        Kind::Template => rel.with_file_name(&format!("{}{}", rel.file_name(), ctx.config.template_extension)),
        _ => rel,
    };
    Ok(match scope {
        Scope::Home => rel,
        Scope::Root => RelPath::parse(ROOT_DIR)?.join(&rel),
    })
}

/// The scope of the file `arg`, and its path below the target of the scope.
fn locate(ctx: &Context, env: &Env, arg: &Path) -> Result<(Scope, RelPath)> {
    let usage = |why: &str| Error::Usage(format!("'{}' {why}", arg.display()));
    let given = env.absolute(arg)?;
    let found = fs::symlink_metadata(&given).map_err(|e| usage(&format!("cannot be imported: {e}")))?;
    let written = normalize(&given);
    let real = outside_path(ctx, &given).map_err(usage)?;
    let (scope, rel) = below_target(ctx, env, &written, &real)
        .ok_or_else(|| usage("is not below the home target or the root target"))?;
    let rel = rel.to_str().ok_or_else(|| usage("is not valid UTF-8"))?;
    let rel = RelPath::parse(rel)?;
    // `..` after a symlink names another file than the written path does.
    let dest = ctx.target_root(scope).join(rel.as_path());
    match fs::symlink_metadata(&dest) {
        Ok(m) if (m.dev(), m.ino()) == (found.dev(), found.ino()) => Ok((scope, rel)),
        _ => Err(usage(&format!("is not {}; pass the path without '..'", dest.display()))),
    }
}

/// The scope of a file, and its path below the target of the scope. The path
/// as written comes first, so a symlinked directory above the file
/// (`~/.config`, `/etc` on macOS) keeps its name; then the real path.
fn below_target<'a>(ctx: &Context, env: &Env, written: &'a Path, real: &'a Path) -> Option<(Scope, &'a Path)> {
    // HOME can name the home target through a symlink.
    let home = (ctx.home == ctx.home_target).then(|| normalize(&env.home));
    [
        (written, Some(&ctx.home_target), Scope::Home),
        (written, home.as_ref(), Scope::Home),
        (real, Some(&ctx.home_target), Scope::Home),
        (written, Some(&ctx.root_target), Scope::Root),
        (real, Some(&ctx.root_target), Scope::Root),
    ]
    .into_iter()
    .find_map(|(path, base, scope)| Some((scope, path.strip_prefix(base?).ok()?)))
}

/// `path` with its directory resolved; the last component stays as it is.
/// A path in a directory of rustow itself is an error.
fn outside_path(ctx: &Context, path: &Path) -> Result<PathBuf, &'static str> {
    let dir = path.parent().and_then(|p| p.canonicalize().ok());
    let (Some(dir), Some(name)) = (dir, path.file_name()) else {
        return Err("does not name a file");
    };
    let real = dir.join(name);
    if real.starts_with(&ctx.root) {
        return Err("is inside the repository already");
    }
    if real.starts_with(&ctx.cache_dir) || real.starts_with(&ctx.state_dir) {
        return Err("is inside the cache or the state directory of rustow");
    }
    Ok(real)
}

/// The report of a file that is rustow's recorded link already. An option
/// that asks for something else is an error: import would not do it.
fn imported(state: &State, args: &ImportArgs, dest: &Path) -> Result<Option<ItemReport>> {
    let Some(record) = state.entries.get(dest) else {
        return Ok(None);
    };
    if record.link_target.is_none() || fs::read_link(dest).ok() != record.link_target {
        return Ok(None);
    }
    let (source, mode) = (record.source.clone(), source::shown_label(&record.mode, record.backend));
    if args.copy || (args.link && mode != "link") || (args.template && mode != "template+link") {
        return Err(Error::Usage(format!(
            "'{}' is imported already as {source} ({mode}); import does not change how a file deploys",
            dest.display()
        )));
    }
    Ok(Some(ItemReport {
        source,
        dest: dest.to_path_buf(),
        mode,
        action: Action::Unchanged,
        detail: Some("already imported".into()),
    }))
}

/// The import of a link to the repository copy that has no record: a run
/// that ended before it saved the state made it. The planner adopts it.
fn check_linked(ctx: &Context, kind: Kind, scope: Scope, path: &RelPath, dest: &Path) -> Result<Option<Import>> {
    let copy = ctx.root.join(path.as_path());
    let (Ok(target), Ok(meta)) = (dest.canonicalize(), fs::symlink_metadata(&copy)) else {
        return Ok(None);
    };
    let ours = match kind {
        Kind::Link => target == copy,
        Kind::Template => target.starts_with(&ctx.cache_dir),
        Kind::Copy => false,
    };
    if !ours {
        return Ok(None);
    }
    let mut import = check_file(ctx, kind, scope, path.clone(), dest, target)?;
    import.linked = true;
    // A cache entry is always private; the repository copy has the real mode.
    import.mode = meta.permissions().mode() & 0o777;
    Ok(Some(import))
}

/// Checks the original `from` and the source `path`, which deploys to `dest`.
fn check_file(ctx: &Context, kind: Kind, scope: Scope, path: RelPath, dest: &Path, from: PathBuf) -> Result<Import> {
    let (mut hash, mut len, mode) = check_original(scope, &from)?;
    let mut source = check_source(ctx, kind, scope, &path, dest)?;
    let mut text = None;
    if kind == Kind::Template {
        let new = template_text(ctx, scope, &path, &fsops::read_file(&from)?, mode)?;
        (hash, len) = (Hash::of(new.as_bytes()), new.len() as u64);
        if new.starts_with(MODE_LINE) {
            let meta = Metadata {
                mode: Some(mode),
                ..Metadata::default()
            };
            source.mode = Mode::TemplateCopy(None, meta);
        }
        text = Some(new);
    }
    let copy = ctx.root.join(path.as_path());
    let exists = fsops::hash_file(&copy).is_ok_and(|(there, _)| there == hash);
    if !exists && fs::symlink_metadata(&copy).is_ok() {
        return Err(Error::Conflict(format!(
            "{path} already exists with other content in the repository; nothing changed"
        )));
    }
    Ok(Import {
        source,
        from,
        text,
        hash,
        len,
        mode,
        exists,
        linked: false,
    })
}

/// The template text for a file with the content `bytes` and `mode`: the
/// content, below a mode line when the deployed file would lose the mode.
/// The text must render to exactly `bytes`.
fn template_text(ctx: &Context, scope: Scope, path: &RelPath, bytes: &[u8], mode: u32) -> Result<String> {
    let refused = |why: &str| {
        Error::Usage(format!(
            "'{path}' is not a template as it is: {why}; import it without --template, then edit it"
        ))
    };
    let content = template::text(path.as_str(), bytes).map_err(|e| refused(&e))?;
    let text = mode_line(ctx, scope, path, mode) + content;
    let context = template::context(&ctx.config.vars, &ctx.host, &ctx.home_target);
    let rendered = template::render_plain(path.as_str(), &text, &context).map_err(|e| refused(&e))?;
    match rendered.as_bytes() == bytes {
        true => Ok(text),
        false => Err(refused("the rendered text differs from the file")),
    }
}

/// The line that keeps `mode`, or nothing when the deployed file gets that
/// mode without it.
fn mode_line(ctx: &Context, scope: Scope, path: &RelPath, mode: u32) -> String {
    let copy = scope == Scope::Root || ctx.config.defaults.mode == DefaultMode::Copy;
    let loses_mode = mode & 0o111 != 0 || (copy && mode != 0o644);
    // Metadata has one home: a [[template_rules]] entry that sets some wins.
    match loses_mode && ctx.config.template_meta(path).is_none() {
        true => format!("{MODE_LINE}{mode:04o}\" %}}\n"),
        false => String::new(),
    }
}

/// Hash, length and mode of the original: a regular file that rustow may replace.
fn check_original(scope: Scope, from: &Path) -> Result<(Hash, u64, u32)> {
    let refused = |why: &str| Err(Error::Usage(format!("'{}' {why}", from.display())));
    let unreadable = |e: Error| Error::Usage(e.to_string());
    if fs::symlink_metadata(from).is_ok_and(|m| m.is_symlink()) {
        return refused("is a symlink; import the file that it names");
    }
    let (_, meta) = fsops::open_regular(from).map_err(unreadable)?;
    let mode = meta.permissions().mode();
    if mode & 0o7000 != 0 {
        return refused("has a setuid, setgid or sticky bit; rustow never deploys such a file");
    }
    if !owner_allowed(meta.uid(), scope, geteuid().as_raw()) {
        return refused(&format!("belongs to uid {}, not to you", meta.uid()));
    }
    let (hash, len) = fsops::hash_file(from).map_err(unreadable)?;
    Ok((hash, len, mode & 0o777))
}

/// Your own files, and for system files also those of root: the planner
/// would rewrite a file of another user, and change its owner.
fn owner_allowed(uid: u32, scope: Scope, me: u32) -> bool {
    uid == me || (scope == Scope::Root && uid == 0)
}

/// The source at the repository path `path`, which must deploy back to `dest`.
fn check_source(ctx: &Context, kind: Kind, scope: Scope, path: &RelPath, dest: &Path) -> Result<Source> {
    let refused = |why: String| Error::Usage(format!("'{path}' {why}"));
    check_not_ignored(ctx, path)?;
    let elsewhere = |why: String| refused(format!("would not deploy back to {}: {why}", dest.display()));
    let mut config = ctx.config.clone();
    if kind == Kind::Copy {
        config.added_files.insert(path.clone());
    }
    let source = source::classify(path, &config).map_err(elsewhere)?;
    if source.scope != scope || ctx.dest_path(&source) != dest {
        let to = ctx.dest_path(&source);
        return Err(elsewhere(format!("it would deploy to {}", to.display())));
    }
    if kind == Kind::Link && source.mode != Mode::Link {
        return Err(refused("is registered as a copy; import it with --copy".into()));
    }
    check_parents(ctx, path)?;
    Ok(source)
}

/// rustow never deploys a reserved or an ignored path.
fn check_not_ignored(ctx: &Context, path: &RelPath) -> Result<()> {
    let refused = |why: String| Err(Error::Usage(format!("'{path}' {why}")));
    if ctx.ignore.is_reserved(path, false) {
        return refused("is reserved by rustow and is never deployed".into());
    }
    if ctx.ignore.is_ignored(path, false) {
        let by = ctx.ignore.ignoring_rule(path, false).unwrap_or(IGNORE_FILE);
        return refused(format!("is ignored by {by}"));
    }
    Ok(())
}

/// Each directory above `path` that the repository has must be a real one:
/// a symlink can lead out of the repository.
fn check_parents(ctx: &Context, path: &RelPath) -> Result<()> {
    for parent in path.ancestors() {
        let Ok(meta) = fs::symlink_metadata(ctx.root.join(parent)) else {
            continue;
        };
        if !meta.is_dir() {
            let what = source::unexpected_kind(meta.file_type()).unwrap_or("a file");
            return Err(Error::Usage(format!(
                "'{parent}' in the repository is {what}, not a directory"
            )));
        }
    }
    Ok(())
}

/// Another source must not deploy to the destination of an import.
fn check_collisions(ctx: &Context, discovery: &Discovery, imports: &[Import]) -> Result<()> {
    let new = imports.iter().filter(|i| !i.exists).map(|i| &i.source);
    let sources: Vec<Source> = discovery.sources.iter().chain(new).cloned().collect();
    let collisions = source::check_collisions(&sources, plan::case_folding(ctx));
    let ours = |c: &source::Collision| imports.iter().any(|i| c.sources.contains(&i.source.path));
    match collisions.into_iter().find(ours) {
        Some(c) => Err(Error::Conflict(format!("{c}; nothing changed"))),
        None => Ok(()),
    }
}

/// Writes the repository copies that are not there yet.
pub fn write(ctx: &Context, batch: &Batch) -> Result<()> {
    batch
        .imports
        .iter()
        .filter(|i| !i.exists)
        .try_for_each(|i| write_copy(&ctx.root, i))
}

/// Writes one repository copy, never over a file that is there. A file
/// that changed since the check fails.
fn write_copy(root: &Path, import: &Import) -> Result<()> {
    let me = geteuid().as_raw();
    let path = &import.source.path;
    let mut dir = fsops::open_ready(root, me)?;
    if let Some(parent) = path.parent() {
        for name in parent.components() {
            dir = dir.mkdir(OsStr::new(name), 0o755, me)?.0;
        }
    }
    let mut from: Box<dyn Read> = match &import.text {
        Some(text) => Box::new(text.as_bytes()),
        None => Box::new(fsops::open_regular(&import.from)?.0),
    };
    let meta = FileMeta {
        // The trust rule accepts no source that others can write.
        mode: Some(import.mode & 0o755),
        ..FileMeta::default()
    };
    let temp = fsops::temp_name(&[&dir.path])?;
    let want = (&import.hash, import.len);
    dir.write(OsStr::new(path.file_name()), &temp, &mut from, want, meta, false)
}

/// Registers the copies on this machine, as `rustow file add` does, unless
/// `rustow.toml` lists them. In copy mode, a link needs a registration too,
/// as for `rustow link <path>`.
pub fn register(ctx: &mut Context, state: &mut State, batch: &Batch) {
    for Source { path, mode, .. } in batch.imports.iter().map(|i| &i.source) {
        let kind = match mode {
            Mode::FileCopy(_) if !ctx.config.files.contains_key(path) => Registration::Copy,
            Mode::Link if ctx.config.defaults.mode == DefaultMode::Copy => Registration::Link,
            _ => continue,
        };
        state.registrations.insert(path.clone(), kind);
    }
    ctx.config.added_files = state.copies();
}

/// What the user must know about the imported files, ready to print.
pub fn notices(ctx: &Context, batch: &Batch) -> Vec<String> {
    let registered =
        |i: &&Import| matches!(i.source.mode, Mode::FileCopy(_)) && !ctx.config.files.contains_key(&i.source.path);
    let copies = batch.imports.iter().filter(registered).map(|i| {
        let path = i.source.path.as_str();
        format!(
            "{}: a copy is registered on this machine only; for other machines, add this to rustow.toml:\n\
             [[files]]\nsource = {}\nmode = \"{:04o}\"",
            shown(path),
            shown(&toml_edit::Value::from(path).to_string()),
            i.mode
        )
    });
    let private = batch.imports.iter().filter(|i| i.mode & 0o004 == 0).map(|i| {
        let path = shown(i.source.path.as_str());
        // An encrypted template has no meta block: the mode needs another home first.
        let first = match i.text.as_deref().is_some_and(|t| t.starts_with(MODE_LINE)) {
            true => "move meta.mode to [[template_rules]], then ",
            false => "",
        };
        format!(
            "{path}: others cannot read the original, but the repository holds it as plaintext; \
             {first}run `rustow enc {path}` before you commit it"
        )
    });
    copies.chain(private).collect()
}

/// What a dry run shows: no plan is possible before the copies exist.
pub fn predicted(ctx: &Context, batch: Batch) -> Vec<ItemReport> {
    let new = batch.imports.iter().map(|i| ItemReport {
        source: i.source.path.clone(),
        dest: ctx.dest_path(&i.source),
        mode: i.source.mode.shown_label(),
        action: Action::Import,
        detail: Some(
            match (i.linked, i.source.mode.is_copy()) {
                (true, _) => LINKED,
                (_, true) => IN_PLACE,
                _ => REPLACED,
            }
            .into(),
        ),
    });
    new.chain(batch.done).collect()
}

/// The report of `import` for the deployed item `item`.
pub fn report(mut item: ItemReport) -> ItemReport {
    let detail = match item.action {
        Action::Create | Action::Update => REPLACED,
        Action::Adopt if item.mode.ends_with("link") => LINKED,
        Action::Adopt => IN_PLACE,
        Action::Metadata => "mode or owner changed as rustow.toml says",
        Action::Conflict | Action::Skip | Action::Fail => {
            let why = item.detail.take().unwrap_or_default();
            item.detail = Some(format!("{why}; the repository copy stays; run the import again"));
            return item;
        }
        _ => return item,
    };
    item.action = Action::Import;
    item.detail = Some(detail.into());
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn only_your_files_and_root_owned_system_files_are_allowed() {
        let me = 1000;
        for (uid, scope, allowed) in [
            (me, Scope::Home, true),
            (me, Scope::Root, true),
            (0, Scope::Root, true),
            (0, Scope::Home, false),
            (33, Scope::Home, false),
            (33, Scope::Root, false),
        ] {
            assert_eq!(owner_allowed(uid, scope, me), allowed, "{uid} {scope:?}");
        }
    }

    #[test]
    fn the_flag_then_the_scope_then_the_default_mode_choose_the_kind() {
        use DefaultMode as D;
        let args = |link, copy| ImportArgs {
            link,
            copy,
            template: false,
            paths: Vec::new(),
        };
        for (link, copy, scope, default, want) in [
            (false, false, Scope::Home, D::Symlink, Some(Kind::Link)),
            (false, false, Scope::Home, D::Copy, Some(Kind::Copy)),
            (false, false, Scope::Root, D::Symlink, Some(Kind::Copy)),
            (false, false, Scope::Root, D::Copy, Some(Kind::Copy)),
            (true, false, Scope::Home, D::Symlink, Some(Kind::Link)),
            (true, false, Scope::Home, D::Copy, Some(Kind::Link)),
            (true, false, Scope::Root, D::Symlink, None),
            (false, true, Scope::Home, D::Symlink, Some(Kind::Copy)),
            (false, true, Scope::Root, D::Symlink, Some(Kind::Copy)),
        ] {
            let got = kind(&args(link, copy), scope, default).ok();
            assert_eq!(got, want, "{link} {copy} {scope:?} {default:?}");
        }
    }

    /// A file that appears after the check stays.
    #[test]
    fn a_copy_never_replaces_a_file_in_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("x"), "theirs\n").unwrap();
        let import = Import {
            source: source::classify(&RelPath::parse("x").unwrap(), &Config::default()).unwrap(),
            from: PathBuf::new(),
            text: Some("ours\n".into()),
            hash: Hash::of(b"ours\n"),
            len: 5,
            mode: 0o644,
            exists: false,
            linked: false,
        };
        assert!(write_copy(&root, &import).is_err());
        assert_eq!(fs::read_to_string(root.join("x")).unwrap(), "theirs\n");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "no temporary file stays");
    }
}
