//! `rustow import`: puts existing files into the repository. This module
//! finds the repository path of each file, checks all of them and writes
//! the repository copies. `app::import_cmd` then deploys them with the
//! normal planner and executor, which replace the originals.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;

use crate::cli::ImportArgs;
use crate::error::{Error, Result};
use crate::execute::{Action, ItemReport};
use crate::fsops::{self, FileMeta};
use crate::hash::Hash;
use crate::paths::{RelPath, Scope, normalize};
use crate::repo::{Context, Env};
use crate::source::{self, Source};
use crate::state::State;

const REPLACED: &str = "original replaced by a link";
const IN_PLACE: &str = "original left in place";

/// One file to import, checked.
pub struct Import {
    /// The source that the repository copy will be.
    pub source: Source,
    /// The original file.
    from: PathBuf,
    hash: Hash,
    len: u64,
    /// Mode of the repository copy.
    mode: u32,
    /// The repository copy is there already, with the same content: an
    /// earlier import wrote it and did not finish.
    exists: bool,
}

/// What `check` accepted.
#[derive(Default)]
pub struct Batch {
    pub imports: Vec<Import>,
    /// Files that are imported already.
    pub done: Vec<ItemReport>,
}

/// Checks every path, before anything is written.
pub fn check(ctx: &Context, env: &Env, state: &State, args: &ImportArgs) -> Result<Batch> {
    let mut batch = Batch::default();
    for arg in &args.paths {
        let (scope, rel) = locate(ctx, env, arg)?;
        let dest = ctx.target_root(scope).join(rel.as_path());
        if let Some(report) = imported(state, &dest) {
            batch.done.push(report);
            continue;
        }
        let import = check_file(ctx, rel, dest)?;
        if batch.imports.iter().all(|i| i.source.path != import.source.path) {
            batch.imports.push(import);
        }
    }
    Ok(batch)
}

/// The scope of the file `arg`, and its path below the target of the scope.
/// The path as written comes first, so a symlinked directory above the
/// file (`~/.config`, `/etc` on macOS) keeps its name; then the real path.
fn locate(ctx: &Context, env: &Env, arg: &Path) -> Result<(Scope, RelPath)> {
    let usage = |why: &str| Error::Usage(format!("'{}' {why}", arg.display()));
    let given = env.absolute(arg)?;
    let found = fs::symlink_metadata(&given).map_err(|e| usage(&format!("cannot be imported: {e}")))?;
    let written = normalize(&given);
    let real = real_path(&given).ok_or_else(|| usage("does not name a file"))?;
    // HOME can name the home target through a symlink.
    let home = (ctx.home == ctx.home_target).then(|| normalize(&env.home));
    let bases = [
        (&written, Some(&ctx.home_target), Scope::Home),
        (&written, home.as_ref(), Scope::Home),
        (&real, Some(&ctx.home_target), Scope::Home),
        (&written, Some(&ctx.root_target), Scope::Root),
        (&real, Some(&ctx.root_target), Scope::Root),
    ];
    let (scope, rel) = bases
        .into_iter()
        .find_map(|(path, base, scope)| Some((scope, path.strip_prefix(base?).ok()?)))
        .ok_or_else(|| usage("is not below the home target or the root target"))?;
    if scope == Scope::Root {
        return Err(usage("is a system file; system files cannot be links"));
    }
    let rel = rel.to_str().ok_or_else(|| usage("is not valid UTF-8"))?;
    let rel = RelPath::parse(rel)?;
    // `..` after a symlink names another file than the written path does.
    let dest = ctx.target_root(scope).join(rel.as_path());
    match fs::symlink_metadata(&dest) {
        Ok(m) if (m.dev(), m.ino()) == (found.dev(), found.ino()) => Ok((scope, rel)),
        _ => Err(usage(&format!("is not {}; pass the path without '..'", dest.display()))),
    }
}

/// `path` with its directory resolved; the last component stays as it is.
fn real_path(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The report of a file that is rustow's recorded link already.
fn imported(state: &State, dest: &Path) -> Option<ItemReport> {
    let record = state.entries.get(dest)?;
    let link = record.link_target.as_ref()?;
    (fs::read_link(dest).ok().as_ref() == Some(link)).then(|| ItemReport {
        source: record.source.clone(),
        dest: dest.to_path_buf(),
        mode: source::shown_label(&record.mode, record.backend),
        action: Action::Unchanged,
        detail: Some("already imported".into()),
    })
}

/// Checks the original `from`, which will be the source `path`.
fn check_file(ctx: &Context, path: RelPath, from: PathBuf) -> Result<Import> {
    let usage = |e: Error| Error::Usage(e.to_string());
    let (_, meta) = fsops::open_regular(&from).map_err(usage)?;
    let (hash, len) = fsops::hash_file(&from).map_err(usage)?;
    let source = source::classify(&path, &ctx.config).map_err(|why| Error::Usage(format!("'{path}': {why}")))?;
    let copy = ctx.root.join(path.as_path());
    Ok(Import {
        source,
        from,
        exists: fsops::hash_file(&copy).is_ok_and(|(there, _)| there == hash),
        hash,
        len,
        // The trust rule accepts no source that others can write.
        mode: meta.permissions().mode() & 0o755,
    })
}

/// Writes the repository copies that are not there yet.
pub fn write(ctx: &Context, batch: &Batch) -> Result<()> {
    batch
        .imports
        .iter()
        .filter(|i| !i.exists)
        .try_for_each(|i| write_copy(ctx, i))
}

/// Writes one repository copy, never over a file that is there. A file
/// that changed since the check fails.
fn write_copy(ctx: &Context, import: &Import) -> Result<()> {
    let me = geteuid().as_raw();
    let path = &import.source.path;
    let mut dir = fsops::open_ready(&ctx.root, me)?;
    if let Some(parent) = path.parent() {
        for name in parent.components() {
            dir = dir.mkdir(OsStr::new(name), 0o755, me)?.0;
        }
    }
    let (mut from, _) = fsops::open_regular(&import.from)?;
    let meta = FileMeta {
        mode: Some(import.mode),
        ..FileMeta::default()
    };
    let temp = fsops::temp_name(&[&dir.path])?;
    let want = (&import.hash, import.len);
    dir.write(OsStr::new(path.file_name()), &temp, &mut from, want, meta, false)
}

/// What a dry run shows: no plan is possible before the copies exist.
pub fn predicted(ctx: &Context, batch: Batch) -> Vec<ItemReport> {
    let new = batch.imports.iter().map(|i| ItemReport {
        source: i.source.path.clone(),
        dest: ctx.dest_path(&i.source),
        mode: i.source.mode.shown_label(),
        action: Action::Import,
        detail: Some(if i.source.mode.is_copy() { IN_PLACE } else { REPLACED }.into()),
    });
    new.chain(batch.done).collect()
}

/// The report of `import` for the deployed item `item`.
pub fn report(mut item: ItemReport) -> ItemReport {
    let detail = match item.action {
        Action::Create | Action::Update => REPLACED,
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
