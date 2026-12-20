//! Deployment planning. `decide` is the pure rule table that says what
//! may happen at one path; the planner feeds it real filesystem state.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::config::{Backend, CONFIG_FILE, LOCAL_FILE, Metadata, Owner};
use crate::error::{Error, Result};
use crate::execute::Policy;
use crate::fsops::{self, DirId, FileMeta, Observed, ParentState};
use crate::hash::Hash;
use crate::paths::{RelPath, Scope, link_text};
use crate::repo::Context;
use crate::source::{
    Discovery, Mode, Selector, SkipKind, Skipped, Source, check_collisions, collision_key, shown_label,
};
use crate::state::{Record, State};
use crate::{cache, crypto, fold, template};

/// What a path should be after deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Desired {
    /// A symlink with this exact text.
    Symlink(PathBuf),
    /// A regular file with this content and explicit metadata.
    File { hash: Hash, meta: FileMeta },
}

/// What rustow last applied at the path, from state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded<'a> {
    None,
    /// rustow created a symlink with this text.
    Link(&'a Path),
    /// rustow wrote a file with this content, and this metadata when the
    /// state has it.
    Copy(&'a Hash, Option<&'a FileMeta>),
}

/// Why a destination cannot simply change. `Display` gives the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum Conflict {
    /// Something rustow did not create is in the way.
    #[error("existing destination is not managed by rustow")]
    Unmanaged,
    /// A file rustow wrote was changed by someone else.
    #[error("destination was modified since rustow last applied it")]
    Modified,
    /// An unmodified managed copy would become a symlink (needs authorization).
    #[error("managed copy would be replaced by a symlink")]
    FileToSymlink,
    /// A directory is in the way; never replaced.
    #[error("a directory is in the way")]
    Directory,
    /// A FIFO, socket or device is in the way; never replaced.
    #[error("a special file is in the way")]
    Special,
    /// Several sources map to this destination.
    #[error("several sources map to this destination")]
    Collision,
    /// An ancestor directory is a file or an unsafe symlink.
    #[error("a parent directory is blocked")]
    ParentBlocked,
    /// Parent directories are missing and `create_directories = false`.
    #[error("parent directory is missing and create_directories = false")]
    NoParent,
    /// A symlink would point at a file that someone other than root or the
    /// destination directory's owner can change.
    #[error("untrusted link target")]
    Untrusted,
    /// A system file would come from a source that someone other than
    /// root or the user can change.
    #[error("untrusted source")]
    UntrustedSource,
    /// The user cannot read the destination, and the state has no record of it.
    #[error("cannot read the destination; rustow has no record of it")]
    Unreadable,
    /// A folded directory holds files that are not sources.
    #[error("cannot unfold the folded directory")]
    FoldedStrays,
}

impl Conflict {
    /// Conflicts that `--backup` / `--force` may resolve.
    pub fn resolvable(self) -> bool {
        matches!(
            self,
            Conflict::Unmanaged | Conflict::Modified | Conflict::FileToSymlink | Conflict::Unreadable
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    /// Already correct and recorded.
    UpToDate,
    /// Already correct but not recorded: record it, change nothing.
    Adopt,
    /// Nothing there yet.
    Create,
    /// rustow's own unmodified object: replace it.
    Update,
    /// Content is right; owner or mode must change.
    FixMetadata,
    Conflict(Conflict),
}

/// The rule table (see docs/architecture.md). Pure: no I/O.
pub fn decide(desired: &Desired, observed: &Observed, recorded: Recorded) -> Decision {
    match (desired, observed) {
        (_, Observed::Missing) => Decision::Create,
        (_, Observed::Dir) => Decision::Conflict(Conflict::Directory),
        (_, Observed::Other) => Decision::Conflict(Conflict::Special),
        (_, Observed::Unreadable { mode, uid, gid }) => decide_unreadable(desired, (*mode, *uid, *gid), recorded),
        (_, Observed::Hidden) => decide_hidden(desired, recorded),
        (Desired::Symlink(want), _) => decide_symlink(want, observed, recorded),
        (Desired::File { hash, meta }, _) => decide_file(hash, meta, observed, recorded),
    }
}

/// Rules for a desired symlink over a symlink or a regular file.
fn decide_symlink(want: &Path, observed: &Observed, recorded: Recorded) -> Decision {
    match observed {
        Observed::Symlink(actual) => symlink_over_link(want, actual, recorded),
        Observed::File { hash, .. } => match recorded {
            Recorded::Copy(ours, _) if ours == hash => Decision::Conflict(Conflict::FileToSymlink),
            _ => in_the_way(recorded),
        },
        // `decide` handles the other kinds before it gets here.
        _ => Decision::Conflict(Conflict::Special),
    }
}

fn symlink_over_link(want: &Path, actual: &Path, recorded: Recorded) -> Decision {
    match recorded {
        _ if actual == want && recorded == Recorded::Link(want) => Decision::UpToDate,
        _ if actual == want => Decision::Adopt,
        Recorded::Link(ours) if ours == actual => Decision::Update,
        _ => in_the_way(recorded),
    }
}

/// Something other than rustow's last applied object is at the path: rustow's
/// own object that someone changed when it is recorded, else a foreign one.
fn in_the_way(recorded: Recorded) -> Decision {
    Decision::Conflict(match recorded {
        Recorded::None => Conflict::Unmanaged,
        Recorded::Link(_) | Recorded::Copy(..) => Conflict::Modified,
    })
}

/// Rules for a desired regular file over a symlink or a regular file.
fn decide_file(want: &Hash, meta: &FileMeta, observed: &Observed, recorded: Recorded) -> Decision {
    match observed {
        Observed::Symlink(actual) => match recorded {
            Recorded::Link(ours) if ours == actual => Decision::Update,
            _ => in_the_way(recorded),
        },
        Observed::File { hash, mode, uid, gid } if hash == want => {
            file_same_content(want, meta.matches(*mode, *uid, *gid), recorded)
        }
        Observed::File { hash, .. } => file_other_content(hash, recorded),
        // `decide` handles the other kinds before it gets here.
        _ => Decision::Conflict(Conflict::Special),
    }
}

/// Rules for a regular file that the user cannot read: only the state
/// tells what is in it. It holds rustow's last copy when the state
/// records one; the change checks that before it writes (`Deploy::expect`).
fn decide_unreadable(desired: &Desired, (mode, uid, gid): (u32, u32, u32), recorded: Recorded) -> Decision {
    match (desired, recorded) {
        (_, Recorded::None) => Decision::Conflict(Conflict::Unreadable),
        (Desired::File { hash, meta }, Recorded::Copy(ours, _)) if ours == hash => {
            file_same_content(hash, meta.matches(mode, uid, gid), recorded)
        }
        (Desired::File { .. }, Recorded::Copy(..)) => Decision::Update,
        _ => Decision::Conflict(Conflict::Modified),
    }
}

/// Rules for a destination in a directory that the user cannot search:
/// only the state tells what is there. Without a record, rustow creates
/// it; with one, it holds rustow's last copy with the recorded metadata.
/// The change checks either before it writes (`Deploy::expect`).
fn decide_hidden(desired: &Desired, recorded: Recorded) -> Decision {
    match (desired, recorded) {
        (_, Recorded::None) => Decision::Create,
        (Desired::File { hash, meta }, Recorded::Copy(ours, had)) if ours == hash && had == Some(meta) => {
            Decision::UpToDate
        }
        (Desired::File { .. }, Recorded::Copy(..)) => Decision::Update,
        _ => Decision::Conflict(Conflict::Modified),
    }
}

/// True when a user other than root, `me` and the owner that `desired`
/// sets owns the regular file at the destination: its owner, group and mode
/// are that user's choice, and that user can hold it open.
fn others_file(observed: &Observed, desired: &Desired, me: u32) -> bool {
    let set = match desired {
        Desired::File { meta, .. } => meta.uid,
        Desired::Symlink(_) => None,
    };
    matches!(observed, Observed::File { uid, .. } | Observed::Unreadable { uid, .. }
        if *uid != 0 && *uid != me && set != Some(*uid))
}

/// A metadata fix or an adoption keeps the inode that is there. Another
/// user who owns it can hold it open and write it afterwards, so a file of
/// `others_file` gets a new inode (`Update`), and rustow never records it.
fn not_in_place(decision: Decision, others: bool) -> Decision {
    match decision {
        Decision::FixMetadata | Decision::Adopt if others => Decision::Update,
        _ => decision,
    }
}

/// The file already has the wanted content; `meta_ok` says whether owner and mode match.
fn file_same_content(want: &Hash, meta_ok: bool, recorded: Recorded) -> Decision {
    match (meta_ok, recorded) {
        (false, _) => Decision::FixMetadata,
        (true, Recorded::Copy(ours, _)) if ours == want => Decision::UpToDate,
        (true, _) => Decision::Adopt,
    }
}

fn file_other_content(hash: &Hash, recorded: Recorded) -> Decision {
    match recorded {
        Recorded::Copy(ours, _) if ours == hash => Decision::Update,
        _ => in_the_way(recorded),
    }
}

/// What a planner reads from the record of one destination.
pub fn recorded(record: Option<&Record>) -> Recorded<'_> {
    match record {
        Some(Record {
            link_target: Some(t), ..
        }) => Recorded::Link(t),
        Some(Record {
            applied_hash: Some(h),
            meta,
            ..
        }) => Recorded::Copy(h, meta.as_ref()),
        _ => Recorded::None,
    }
}

const NOT_KEPT: &str = "this plan does not keep the content";

/// Where the content of a planned regular file comes from.
#[derive(Debug)]
pub enum Content {
    /// The repository file `path` of `len` bytes. The plan keeps only its
    /// hash; the file is read again when it is written.
    Source { path: PathBuf, len: u64 },
    /// Rendered or decrypted bytes.
    // shortcut: generated content stays in memory from the plan to the
    // write, so memory grows with the total generated content of a run;
    // render or decrypt again at write time when that becomes too much.
    Generated(Zeroizing<Vec<u8>>),
    /// Rendered or decrypted content of `len` bytes that `build` freed:
    /// `status` needs only its hash.
    Dropped { len: u64 },
}

impl Content {
    pub fn size(&self) -> u64 {
        match self {
            Content::Source { len, .. } | Content::Dropped { len } => *len,
            Content::Generated(bytes) => bytes.len() as u64,
        }
    }

    /// Frees generated bytes and keeps their length.
    fn drop_bytes(&mut self) {
        if let Content::Generated(bytes) = self {
            *self = Content::Dropped {
                len: bytes.len() as u64,
            };
        }
    }

    /// A reader of the content. A source that has another length now
    /// fails with "content changed while rustow was running".
    pub fn open(&self) -> Result<Box<dyn Read + '_>> {
        match self {
            Content::Generated(bytes) => Ok(Box::new(bytes.as_slice())),
            Content::Dropped { .. } => Err(Error::Failed(NOT_KEPT.into())),
            Content::Source { path, len } => match fsops::open_regular(path)? {
                (file, meta) if meta.len() == *len => Ok(Box::new(file)),
                _ => Err(Error::Failed(format!(
                    "{}: content changed while rustow was running; left unchanged",
                    path.display()
                ))),
            },
        }
    }

    /// All of the content in memory, for `diff`.
    pub fn read(&self) -> Result<Cow<'_, [u8]>> {
        match self {
            Content::Generated(bytes) => Ok(Cow::Borrowed(bytes)),
            Content::Source { path, .. } => fsops::read_file(path).map(Cow::Owned),
            Content::Dropped { .. } => Err(Error::Failed(NOT_KEPT.into())),
        }
    }
}

/// A planned cache write behind a cache-backed destination.
#[derive(Debug)]
pub struct CacheWrite {
    pub path: PathBuf,
    pub hash: Hash,
    pub content: Content,
    pub observed: Observed,
    pub decision: Decision,
}

/// Everything the executor needs to deploy one source. A `sudo` deploy
/// goes to the sudo helper as JSON.
#[derive(Debug, Serialize, Deserialize)]
pub struct Deploy {
    /// Real destination path (ancestor symlinks resolved).
    pub path: PathBuf,
    /// Identity of the deepest existing directory of `path` at planning.
    pub dir_id: DirId,
    /// Deepest existing ancestor and the directories to create below it.
    pub missing_dirs: Option<(PathBuf, Vec<String>)>,
    /// Exact mode of the directories to create (`dir_mode`).
    pub dir_mode: u32,
    pub desired: Desired,
    pub observed: Observed,
    pub decision: Decision,
    /// For a destination that the plan could not read or see
    /// (`Observed::Unreadable`, `Observed::Hidden`): the content hash that
    /// the state recorded.
    /// The change reads the file first (the sudo helper as root), and other
    /// content is a conflict.
    pub expect: Option<Hash>,
    /// Content for a regular-file destination. The sudo helper gets it
    /// after the JSON of the job, as raw bytes.
    #[serde(skip)]
    pub content: Option<Content>,
    /// Mode for a regular-file destination when `desired` sets none.
    pub file_mode: u32,
    /// Owner and group for a regular-file destination (see `kept_owner`).
    pub file_owner: (Option<u32>, Option<u32>),
    /// The cache entry behind a link, or behind the recorded link of a
    /// copy. A system file never links, so a `sudo` deploy has none.
    #[serde(skip)]
    pub cache: Option<CacheWrite>,
    pub record: Record,
    pub detail: Option<String>,
    /// Why the effective user cannot write the destination directory: the
    /// item fails before any write, but `diff` still shows its content.
    pub unwritable: Option<String>,
    /// A system file that the user cannot write (or must give to another
    /// owner): the executor writes it through the sudo helper (`needs_sudo`).
    pub sudo: bool,
}

impl Deploy {
    /// A reader of the content that the planned change writes (a new or
    /// replaced regular file, also a metadata change of a file that the
    /// plan could not read: `--force` may replace it), and its length;
    /// empty for any other change.
    pub fn open_content(&self) -> Result<(Box<dyn Read + '_>, u64)> {
        let writes = matches!(
            self.decision,
            Decision::Create | Decision::Update | Decision::Conflict(_)
        ) || (self.decision == Decision::FixMetadata && self.expect.is_some());
        match &self.content {
            Some(content) if writes => Ok((content.open()?, content.size())),
            _ => Ok((Box::new(std::io::empty()), 0)),
        }
    }
}

#[derive(Debug)]
pub enum Step {
    Deploy(Box<Deploy>),
    /// Cannot be planned because of the destination's surroundings.
    Blocked {
        conflict: Conflict,
        detail: String,
    },
    /// Desired content could not be computed (render or decrypt failed).
    Failed(String),
    /// Replace rustow's folded directory symlink at `path` by a real
    /// directory; `dir_id` is its parent directory at planning.
    Unfold {
        path: PathBuf,
        dir_id: DirId,
        observed: Observed,
    },
}

#[derive(Debug)]
pub struct PlanItem {
    pub source: Source,
    /// Destination as configured (target root + relative path); state key.
    pub dest: PathBuf,
    pub step: Step,
    /// What the executor does with a conflict of this item.
    pub policy: Policy,
}

impl PlanItem {
    /// An item that leaves a conflict alone (`Plan::set_policy` changes it).
    fn new(source: Source, dest: PathBuf, step: Step) -> PlanItem {
        PlanItem {
            source,
            dest,
            step,
            policy: Policy::Skip,
        }
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    pub items: Vec<PlanItem>,
}

impl Plan {
    /// Gives every item the same policy.
    pub fn set_policy(&mut self, policy: Policy) {
        self.items.iter_mut().for_each(|i| i.policy = policy);
    }

    /// For `import`: a conflict with a regular file that already has the
    /// content which rustow deploys becomes an update. The executor checks
    /// the file again, then replaces it with one rename. Any other
    /// conflict stays, also one on the cache entry.
    pub fn replace_identical(&mut self) {
        for item in &mut self.items {
            if let Step::Deploy(d) = &mut item.step
                && matches!(d.decision, Decision::Conflict(c) if c.resolvable())
                && let Observed::File { hash, .. } = &d.observed
                && hash == d.record.applied_hash.as_ref().unwrap_or(&d.record.source_hash)
            {
                d.decision = Decision::Update;
            }
        }
    }
}

/// What the desired destination looks like for one source.
struct Want {
    desired: Desired,
    content: Option<Content>,
    file_mode: u32,
    cache: Option<(PathBuf, Zeroizing<Vec<u8>>)>,
    record: Record,
}

/// Whether each scope's target ignores case (see `case_insensitive`).
pub fn case_folding(ctx: &Context) -> impl Fn(Scope) -> bool + use<> {
    let home = case_insensitive(&ctx.home_target);
    let root = case_insensitive(&ctx.root_target);
    move |scope| match scope {
        Scope::Home => home,
        Scope::Root => root,
    }
}

/// True when the filesystem at `dir` ignores case: the same directory is
/// found again with the case of one path component swapped. A path with
/// no letter to swap counts as case-sensitive.
/// shortcut: "/" has no component, so a root target of "/" counts as
/// case-sensitive; probe a known entry if a case-insensitive "/" matters.
fn case_insensitive(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    for path in dir.ancestors() {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
            continue;
        };
        let upper = name.to_uppercase();
        let swapped = if upper != name { upper } else { name.to_lowercase() };
        if swapped != name {
            return id(path).is_some() && id(path) == id(&parent.join(swapped));
        }
    }
    false
}

/// Collision text for every source involved in a collision. `dest_path`
/// gives a source's absolute destination; `folded` tells whether a
/// scope's target ignores case.
fn collision_details(
    discovery: &Discovery,
    dest_path: impl Fn(&Source) -> PathBuf,
    folded: impl Fn(Scope) -> bool,
) -> BTreeMap<(Scope, &RelPath), String> {
    let mut collided = BTreeMap::new();
    let by_path: HashMap<&RelPath, &Source> = discovery.sources.iter().map(|s| (&s.path, s)).collect();
    for c in check_collisions(&discovery.sources, &folded) {
        let detail = c.to_string();
        for s in c.sources.iter().filter_map(|p| by_path.get(p)) {
            collided.insert((s.scope, &s.dest), detail.clone());
        }
    }
    // The home and root targets can overlap (`rustowroot/home/<user>/x`).
    let mut by_path: BTreeMap<PathBuf, Vec<&Source>> = BTreeMap::new();
    for s in &discovery.sources {
        let path = dest_path(s);
        let key = match folded(s.scope) {
            true => PathBuf::from(collision_key(&path.to_string_lossy(), true)),
            false => path,
        };
        by_path.entry(key).or_default().push(s);
    }
    for group in by_path.values().filter(|g| g.len() > 1) {
        let names: Vec<&str> = group.iter().map(|s| s.path.as_str()).collect();
        let detail = format!(
            "sources {} map to the same destination '{}'",
            names.join(", "),
            dest_path(group[0]).display()
        );
        for s in group {
            collided.entry((s.scope, &s.dest)).or_insert_with(|| detail.clone());
        }
    }
    collided
}

/// Plans `selected` sources. Collisions are checked across all of
/// `discovery`, so a selected source that collides with an unselected
/// one is still blocked. Without `keep_content`, each item frees its
/// rendered or decrypted bytes once it is planned (`status`).
pub fn build(
    ctx: &Context,
    discovery: &Discovery,
    selected: &[&Source],
    state: &State,
    keep_content: bool,
) -> Result<Plan> {
    let collided = collision_details(discovery, |s| ctx.dest_path(s), case_folding(ctx));
    let mut folding = fold::analyze(ctx, discovery, selected, state, &collided)?;
    let mut items = Vec::with_capacity(selected.len());
    for dir in &folding.folds {
        items.push(plan_fold(ctx, dir, state)?);
    }
    let blocked = plan_unfolds(ctx, discovery, &mut folding, state, &mut items)?;
    for source in selected.iter().filter(|s| !folding.covered(s)) {
        let item = match below_blocked_unfold(ctx, source, &blocked) {
            Some(item) => item,
            None => plan_source(ctx, source, state, &collided, &folding)?,
        };
        items.push(kept(item, keep_content));
    }
    hold_partial_unfolds(discovery, &mut items);
    items.sort_by(|a, b| (a.source.scope, &a.source.path).cmp(&(b.source.scope, &b.source.path)));
    Ok(Plan { items })
}

/// `item`, without its rendered or decrypted bytes unless `keep`.
fn kept(mut item: PlanItem, keep: bool) -> PlanItem {
    if let (false, Step::Deploy(d)) = (keep, &mut item.step) {
        d.content.iter_mut().for_each(Content::drop_bytes);
        d.cache.iter_mut().for_each(|c| c.content.drop_bytes());
    }
    item
}

/// One source that is not covered by a fold: blocked by a collision, or planned on its own.
fn plan_source(
    ctx: &Context,
    source: &Source,
    state: &State,
    collided: &BTreeMap<(Scope, &RelPath), String>,
    folding: &fold::Folding,
) -> Result<PlanItem> {
    let dest = ctx.dest_path(source);
    let step = match collided.get(&(source.scope, &source.dest)) {
        Some(detail) => blocked(Conflict::Collision, detail.clone()),
        None => plan_one(ctx, source, &dest, state, folding.unfolding(source))?,
    };
    Ok(PlanItem::new(source.clone(), dest, step))
}

/// A whole directory deployed as one symlink into the repository.
fn plan_fold(ctx: &Context, dir: &RelPath, state: &State) -> Result<PlanItem> {
    let source = Source {
        path: dir.clone(),
        scope: Scope::Home,
        dest: dir.clone(),
        mode: Mode::Link,
    };
    let dest = ctx.dest_path(&source);
    let mut step = plan_one(ctx, &source, &dest, state, None)?;
    if let Step::Deploy(d) = &mut step {
        d.record.folded_dir = true;
        d.detail = Some("folded directory".into());
    }
    Ok(PlanItem::new(source, dest, step))
}

/// Replaces rustow's folded directory link by a real directory, unless
/// files written through the link would disappear from view.
/// Plans every unfold and returns the directories that cannot be
/// unfolded; only real unfolds stay in `folding.unfolds`.
fn plan_unfolds(
    ctx: &Context,
    discovery: &Discovery,
    folding: &mut fold::Folding,
    state: &State,
    items: &mut Vec<PlanItem>,
) -> Result<BTreeSet<RelPath>> {
    let sources: HashSet<&RelPath> = discovery.sources.iter().map(|s| &s.path).collect();
    let mut blocked = BTreeSet::new();
    for dir in &folding.unfolds {
        let item = plan_unfold(ctx, &sources, dir, state)?;
        if !matches!(item.step, Step::Unfold { .. }) {
            blocked.insert(dir.clone());
        }
        items.push(item);
    }
    folding.unfolds.retain(|d| !blocked.contains(d));
    Ok(blocked)
}

/// A source below a folded directory that cannot be unfolded is blocked
/// too: its destination path still runs through rustow's folded link.
fn below_blocked_unfold(ctx: &Context, source: &Source, blocked: &BTreeSet<RelPath>) -> Option<PlanItem> {
    let dir = fold::dir_above(source, blocked)?;
    Some(PlanItem::new(
        source.clone(),
        ctx.dest_path(source),
        unfold_pending(dir),
    ))
}

fn unfold_pending(dir: &RelPath) -> Step {
    blocked(
        Conflict::ParentBlocked,
        format!("the folded directory {dir} cannot be unfolded yet"),
    )
}

/// An unfold empties the folded directory, so it may run only when this
/// run deploys again every source below it. Otherwise the unfold becomes
/// a conflict and no deploy below it runs.
fn hold_partial_unfolds(discovery: &Discovery, items: &mut [PlanItem]) {
    let held = not_redeployed(discovery, items);
    let held_dirs: BTreeSet<RelPath> = held.keys().cloned().collect();
    for item in items.iter_mut() {
        if let Some(missing) = held.get(&item.source.path) {
            let dir = &item.source.path;
            let detail = format!("{missing} would not be deployed again; run `rustow apply {dir}`");
            item.step = blocked(Conflict::FoldedStrays, detail);
        } else if let Some(dir) = fold::dir_above(&item.source, &held_dirs)
            && matches!(item.step, Step::Deploy(_))
        {
            item.step = unfold_pending(dir);
        }
    }
}

/// For each unfolding directory of `items`, the first source below it
/// that `items` does not deploy without a conflict.
fn not_redeployed<'a>(discovery: &'a Discovery, items: &[PlanItem]) -> BTreeMap<RelPath, &'a RelPath> {
    let unfolds: BTreeSet<RelPath> = items
        .iter()
        .filter(|i| matches!(i.step, Step::Unfold { .. }))
        .map(|i| i.source.dest.clone())
        .collect();
    let clean: HashSet<&RelPath> = items
        .iter()
        .filter(|i| deploys_cleanly(&i.step))
        .map(|i| &i.source.path)
        .collect();
    let mut held = BTreeMap::new();
    for s in discovery.sources.iter().filter(|s| !clean.contains(&s.path)) {
        if let Some(dir) = fold::dir_above(s, &unfolds) {
            held.entry(dir.clone()).or_insert(&s.path);
        }
    }
    held
}

fn deploys_cleanly(step: &Step) -> bool {
    let conflict = |d: &Decision| matches!(d, Decision::Conflict(_));
    matches!(step, Step::Deploy(d) if !conflict(&d.decision)
        && !d.cache.as_ref().is_some_and(|c| conflict(&c.decision))
        && d.unwritable.is_none())
}

fn plan_unfold(ctx: &Context, sources: &HashSet<&RelPath>, dir: &RelPath, state: &State) -> Result<PlanItem> {
    let source = Source {
        path: dir.clone(),
        scope: Scope::Home,
        dest: dir.clone(),
        mode: Mode::Link,
    };
    let dest = ctx.dest_path(&source);
    let strays = fold::strays(ctx, sources, dir)?;
    let link = state.entries.get(&dest).and_then(|r| r.link_target.clone());
    let step = match (
        fsops::parent_state(&ctx.home_target, dir, geteuid().as_raw())?,
        strays.is_empty(),
    ) {
        (_, false) => {
            let detail = format!(
                "{} is not a source and would disappear from view; move it out of the repository, \
                 or make it a source (remove its ignore rule)",
                strays[0]
            );
            blocked(Conflict::FoldedStrays, detail)
        }
        (ParentState::Ready { dir: parent, id }, true) => unfold_step(parent.join(dir.file_name()), id, link)?,
        _ => Step::Blocked {
            conflict: Conflict::ParentBlocked,
            detail: dest.display().to_string(),
        },
    };
    Ok(PlanItem::new(source, dest, step))
}

/// Unfolds `path` only when it is still the link rustow recorded. `fold`
/// checked this already; a mismatch means the link changed during planning.
fn unfold_step(path: PathBuf, dir_id: DirId, link: Option<PathBuf>) -> Result<Step> {
    Ok(match fsops::inspect(&path)? {
        observed @ Observed::Symlink(_) if Some(&observed) == link.map(Observed::Symlink).as_ref() => {
            Step::Unfold { path, dir_id, observed }
        }
        _ => Step::Blocked {
            conflict: Conflict::Unmanaged,
            detail: "folded link changed".into(),
        },
    })
}

/// Real destination path and the directories to create for it. Below an
/// unfolding directory, that directory counts as missing.
fn locate(ctx: &Context, source: &Source, unfolding: Option<&RelPath>) -> Result<ParentState> {
    let (root, me) = (ctx.target_root(source.scope), geteuid().as_raw());
    let Some(dir) = unfolding else {
        return fsops::parent_state(root, &source.dest, me);
    };
    match fsops::parent_state(root, dir, me)? {
        ParentState::Ready { dir: existing, id } => {
            let below = source.dest.parent().and_then(|p| p.strip_prefix(dir));
            let mut missing = vec![dir.file_name().to_owned()];
            missing.extend(below.iter().flat_map(|b| b.components().map(str::to_owned)));
            Ok(ParentState::Missing { existing, id, missing })
        }
        other => Ok(other),
    }
}

/// Directories to create: the deepest existing ancestor and the names below it.
type MissingDirs = Option<(PathBuf, Vec<String>)>;

/// Result of locating a destination: its path, the identity of its
/// deepest existing directory, or a step that ends planning early.
enum Located {
    At(PathBuf, DirId, MissingDirs),
    Early(Step),
}

fn blocked(conflict: Conflict, detail: String) -> Step {
    Step::Blocked { conflict, detail }
}

/// Finds the real destination path and the directories to create for it.
fn locate_dest(
    ctx: &Context,
    (source, state): (&Source, &State),
    dest: &Path,
    unfolding: Option<&RelPath>,
) -> Result<Located> {
    let (path, id, missing_dirs) = match locate(ctx, source, unfolding)? {
        ParentState::Ready { dir, id } => (dir.join(source.dest.file_name()), id, None),
        ParentState::Blocked { path, reason } => {
            let detail = format!("{}: {reason}", path.display());
            return Ok(Located::Early(blocked(Conflict::ParentBlocked, detail)));
        }
        ParentState::Missing { .. } if !ctx.config.defaults.create_directories => {
            return Ok(Located::Early(blocked(Conflict::NoParent, dest.display().to_string())));
        }
        ParentState::Missing { existing, id, missing } => {
            let path = missing
                .iter()
                .fold(existing.clone(), |p, m| p.join(m))
                .join(source.dest.file_name());
            (path, id, Some((existing, missing)))
        }
    };
    if [&ctx.root, &ctx.cache_dir, &ctx.state_dir]
        .iter()
        .any(|d| path.starts_with(d))
    {
        let detail = repo_symlink(ctx, source, state).unwrap_or_else(|| {
            format!(
                "{} resolves inside the repository, its cache or the state directory",
                path.display()
            )
        });
        return Ok(Located::Early(blocked(Conflict::ParentBlocked, detail)));
    }
    Ok(Located::At(path, id, missing_dirs))
}

/// What to do when a directory above `source`'s destination is a symlink
/// into the repository that the state does not record (a GNU Stow fold,
/// say); `None` for any other case.
fn repo_symlink(ctx: &Context, source: &Source, state: &State) -> Option<String> {
    let target = ctx.target_root(source.scope);
    let dir = source.dest.ancestors().rev().find(|d| {
        let abs = target.join(d);
        fs::symlink_metadata(&abs).is_ok_and(|m| m.is_symlink())
            && fs::canonicalize(&abs).is_ok_and(|real| real.starts_with(&ctx.root))
    })?;
    if state.entries.contains_key(&target.join(dir)) {
        return None;
    }
    let never = if source.scope == Scope::Home && fold::never_folds(dir) {
        " and never folds"
    } else {
        ""
    };
    Some(format!(
        "{} is a symlink into the repository that rustow does not manage{never}; replace it with a real directory",
        target.join(dir).display()
    ))
}

/// A symlink must point only at a file that nobody but root or the
/// destination directory's owner can change: the cache entry of a
/// cache-backed link, or the repository source of an ordinary link. Only
/// home links reach this check; the root scope never yields a link mode.
fn check_link_trust(
    ctx: &Context,
    source: &Source,
    path: &Path,
    missing_dirs: &MissingDirs,
    want: &Want,
) -> Result<Option<Step>> {
    if source.mode.is_copy() {
        return Ok(None);
    }
    let (target, what, fix) = match &want.cache {
        Some((cache_path, _)) => (
            cache_path.clone(),
            "cache entry",
            "copy it instead with [[template_rules]] metadata or `rustow file add`",
        ),
        None => (
            ctx.root.join(source.path.as_path()),
            "repository source",
            "copy it instead with `rustow file add`",
        ),
    };
    let dir = dest_dir(path, missing_dirs);
    Ok(fsops::trust_cache(&target, fsops::owner_of(dir)?).err().map(|why| {
        let fix = unsafe_cache(want, &target).unwrap_or(fix);
        blocked(Conflict::Untrusted, format!("{what}: {why}; {fix}"))
    }))
}

/// The hint for a cache entry that is not safe for its own user either,
/// for example in a cache directory that others can write: a copy does
/// not make the cache safe.
fn unsafe_cache(want: &Want, target: &Path) -> Option<&'static str> {
    (want.cache.is_some() && fsops::trust_cache(target, geteuid().as_raw()).is_err())
        .then_some("fix the permissions of that path (rustow makes its cache directories with mode 0700)")
}

/// Why another user can change what rustow does as root from this
/// repository: the trust rule of link targets (`fsops::trust_cache`), for
/// the current user, on `rustow.toml`, which decides the destination,
/// metadata and `[vars]` of system files and which ones a
/// `[[global_rules]]` entry removes, on `rustow.local.toml`, which decides
/// the class and the last word on `[vars]`, and on `.rustowignore`, which
/// decides which system sources exist. `None` when all pass. A missing
/// file passes when nobody else can create it.
fn untrusted_config(ctx: &Context) -> Option<String> {
    let me = geteuid().as_raw();
    [CONFIG_FILE, LOCAL_FILE, crate::ignore::IGNORE_FILE]
        .iter()
        .find_map(|name| fsops::trust_cache(&ctx.root.join(name), me).err())
}

/// Why another user can change what rustow installs as root from the
/// system source `source`: `untrusted_config`, or the trust rule on its
/// repository path. `None` for a home source or a trusted one. `check`
/// reports it too.
pub fn untrusted_source(ctx: &Context, source: &Source) -> Option<String> {
    if source.scope != Scope::Root {
        return None;
    }
    let why = untrusted_system(ctx, &source.path)?;
    Some(format!("{why}; another user can change what rustow installs as root"))
}

/// Why another user can choose what rustow does as root with the system
/// source `path`: `untrusted_config`, or the trust rule on `path`. A source
/// that is gone is checked at its deepest existing directory.
fn untrusted_system(ctx: &Context, path: &RelPath) -> Option<String> {
    untrusted_config(ctx).or_else(|| fsops::trust_cache(&ctx.root.join(path.as_path()), geteuid().as_raw()).err())
}

/// The directory a destination is written into: its parent, or the
/// deepest existing ancestor while directories are still missing.
fn dest_dir<'a>(path: &'a Path, missing_dirs: &'a MissingDirs) -> &'a Path {
    missing_dirs
        .as_ref()
        .map_or_else(|| path.parent().unwrap_or(path), |(existing, _)| existing)
}

/// Why a decision that writes cannot write into the destination directory as
/// the effective user. The plan carries it, so a dry run predicts the failure.
fn unwritable(path: &Path, missing_dirs: &MissingDirs, decision: Decision) -> Option<String> {
    let writes = match decision {
        Decision::Create | Decision::Update => true,
        Decision::Conflict(c) => c.resolvable(),
        _ => false,
    };
    if !writes {
        return None;
    }
    let dir = dest_dir(path, missing_dirs);
    let errno = dir_write_error(dir)?;
    let err = Error::Io {
        context: format!("cannot write to directory {}", dir.display()),
        source: errno.into(),
    };
    Some(with_privilege_hint(err))
}

/// Why the effective user cannot add or remove entries in `dir`.
fn dir_write_error(dir: &Path) -> Option<nix::errno::Errno> {
    use nix::unistd::{AccessFlags, faccessat};
    let access = AccessFlags::W_OK | AccessFlags::X_OK;
    faccessat(nix::fcntl::AT_FDCWD, dir, access, nix::fcntl::AtFlags::AT_EACCESS).err()
}

/// True when a system file must go and the user cannot read it (the helper
/// checks it as root), or removing it, and the directories above it that
/// rustow created (they go too when they are empty), needs a directory
/// that the user cannot write. A home file never needs sudo.
fn removal_needs_sudo(
    scope: Scope,
    verdict: &Verdict,
    path: &Path,
    created: &std::collections::BTreeSet<PathBuf>,
) -> bool {
    let observed = match verdict {
        Verdict::Remove { observed, .. } if scope == Scope::Root => observed,
        _ => return false,
    };
    if matches!(observed, Observed::Unreadable { .. } | Observed::Hidden) {
        return true;
    }
    for dir in path.ancestors().skip(1) {
        if dir_write_error(dir).is_some() {
            return true;
        }
        if !created.contains(dir) {
            return false;
        }
    }
    false
}

/// The sudo rule: a system file that must change goes through the sudo
/// helper when the user cannot write its directory, or when it must belong
/// to another user or to a group that the user is not a member of (an
/// owner may give its file any of its own groups), or when the user cannot
/// read it (`unreadable`: the helper checks it as root). A home file never
/// does: it keeps `unwritable`.
fn needs_sudo(
    scope: Scope,
    decision: Decision,
    unwritable: Option<String>,
    owner: (Option<u32>, Option<u32>),
    unreadable: bool,
) -> (Option<String>, bool) {
    match scope {
        Scope::Root if changes(decision) && (unwritable.is_some() || foreign(owner) || unreadable) => (None, true),
        _ => (unwritable, false),
    }
}

/// True when a file must belong to another user, or to a group that the
/// user is not a member of: only root can give it that owner.
fn foreign((uid, gid): (Option<u32>, Option<u32>)) -> bool {
    uid.is_some_and(|u| u != geteuid().as_raw()) || gid.is_some_and(|g| !my_group(g))
}

/// Why a home file that must change cannot get its `owner` (a home file
/// never uses sudo): `apply` would fail with this error, and the plan
/// carries it, so `status` and a dry run show it too. Root may give it any owner.
fn home_owner_error(
    scope: Scope,
    decision: Decision,
    path: &Path,
    owner: (Option<u32>, Option<u32>),
) -> Option<String> {
    if scope != Scope::Home || !changes(decision) || geteuid().is_root() || !foreign(owner) {
        return None;
    }
    let err = Error::Io {
        context: format!("set owner of {}", path.display()),
        source: nix::errno::Errno::EPERM.into(),
    };
    Some(with_privilege_hint(err))
}

/// True when `decision` changes the destination (under `--force` too).
fn changes(decision: Decision) -> bool {
    match decision {
        Decision::Create | Decision::Update | Decision::FixMetadata => true,
        Decision::Conflict(c) => c.resolvable(),
        Decision::UpToDate | Decision::Adopt => false,
    }
}

/// True when `gid` is the effective group or a supplementary group of
/// this process: the groups that `chown` lets a file owner choose.
fn my_group(gid: u32) -> bool {
    gid == nix::unistd::getegid().as_raw()
        || rustix::process::getgroups().is_ok_and(|groups| groups.iter().any(|g| g.as_raw() == gid))
}

/// Reads the destination; a failed read becomes a `Failed` step.
fn observe_dest(path: &Path, missing_dirs: &MissingDirs) -> std::result::Result<Observed, Step> {
    if missing_dirs.is_some() {
        return Ok(Observed::Missing);
    }
    fsops::inspect(path).map_err(|e| Step::Failed(with_privilege_hint(e)))
}

/// Checks the trust of a system source and of a link target, then reads
/// the destination; `Err` carries the step that ends planning.
fn inspect_dest(
    ctx: &Context,
    source: &Source,
    path: &Path,
    missing_dirs: &MissingDirs,
    want: &Want,
) -> Result<std::result::Result<Observed, Step>> {
    if let Some(why) = untrusted_source(ctx, source) {
        return Ok(Err(blocked(Conflict::UntrustedSource, why)));
    }
    if let Some(step) = check_link_trust(ctx, source, path, missing_dirs, want)? {
        return Ok(Err(step));
    }
    Ok(observe_dest(path, missing_dirs))
}

/// Mode for a regular-file destination: keep the existing mode unless one is
/// set, or `others` own the file (it gets the mode of a new file).
/// Owner and group for a rewritten regular file: explicit metadata wins;
/// otherwise an existing file keeps its owner and group (a root-run update
/// of /etc/app.conf must not turn root:app into root:root), unless `others`
/// own it: then the new file belongs to the writer.
fn kept_owner(observed: &Observed, desired: &Desired, others: bool) -> (Option<u32>, Option<u32>) {
    match (observed, desired) {
        (Observed::File { uid, gid, .. } | Observed::Unreadable { uid, gid, .. }, Desired::File { meta, .. })
            if !others =>
        {
            (meta.uid.or(Some(*uid)), meta.gid.or(Some(*gid)))
        }
        (_, Desired::File { meta, .. }) => (meta.uid, meta.gid),
        _ => (None, None),
    }
}

fn file_mode_for(observed: &Observed, want: &Want, others: bool) -> u32 {
    match (observed, &want.desired) {
        (Observed::File { mode, .. } | Observed::Unreadable { mode, .. }, Desired::File { meta, .. })
            if meta.mode.is_none() && !others =>
        {
            *mode
        }
        _ => want.file_mode,
    }
}

fn plan_one(ctx: &Context, source: &Source, dest: &Path, state: &State, unfolding: Option<&RelPath>) -> Result<Step> {
    let record = state.entries.get(dest);
    let (path, dir_id, missing_dirs) = match locate_dest(ctx, (source, state), dest, unfolding)? {
        Located::At(path, dir_id, missing_dirs) => (path, dir_id, missing_dirs),
        Located::Early(step) => return Ok(step),
    };
    let want = match want(ctx, source, &path) {
        Ok(w) => w,
        Err(msg) => return Ok(Step::Failed(msg)),
    };
    let observed = match inspect_dest(ctx, source, &path, &missing_dirs, &want)? {
        Ok(o) => o,
        Err(step) => return Ok(step),
    };
    deploy_step(source, record, (path, dir_id, missing_dirs), want, observed)
}

/// True when the symlink at `path` reaches the wanted link target in other text.
fn same_link(path: &Path, observed: &Observed, desired: &Desired) -> bool {
    match (observed, desired) {
        (Observed::Symlink(have), Desired::Symlink(want)) => crate::paths::same_link_target(path, have, want),
        _ => false,
    }
}

/// Decides what to do at the destination and assembles the deploy step.
fn deploy_step(
    source: &Source,
    record: Option<&Record>,
    (path, dir_id, missing_dirs): (PathBuf, DirId, MissingDirs),
    want: Want,
    observed: Observed,
) -> Result<Step> {
    let others = others_file(&observed, &want.desired, geteuid().as_raw());
    let decision = match decide(&want.desired, &observed, recorded(record)) {
        // The same link in another spelling (an absolute path to the source):
        // rewrite it in rustow's form; it already points where rustow would.
        Decision::Conflict(Conflict::Unmanaged | Conflict::Modified) if same_link(&path, &observed, &want.desired) => {
            Decision::Update
        }
        decision => not_in_place(decision, others),
    };
    let expect = expected(&observed, record);
    let detail = broken_link_detail(&path, &observed, decision).or_else(|| expect.as_ref().map(|_| COMPARED.into()));
    let file_mode = file_mode_for(&observed, &want, others);
    let file_owner = kept_owner(&observed, &want.desired, others);
    let (unwritable, sudo) = needs_sudo(
        source.scope,
        decision,
        unwritable(&path, &missing_dirs, decision)
            .or_else(|| home_owner_error(source.scope, decision, &path, file_owner)),
        file_owner,
        // In a sticky directory only root or the owner may replace another user's file.
        matches!(observed, Observed::Unreadable { .. } | Observed::Hidden) || others,
    );
    // A copy writes its cache entry only while the recorded link uses it:
    // an edit made through that link is then a conflict, not lost.
    let linked = |p: &PathBuf| record.is_some_and(|r| r.link_target.is_some() && r.cache_path.as_ref() == Some(p));
    let cache = match want
        .cache
        .filter(|(cache_path, _)| !source.mode.is_copy() || linked(cache_path))
        .map(|(cache_path, bytes)| plan_cache(cache_path, bytes, record))
    {
        Some(Err(e)) => return Ok(Step::Failed(with_privilege_hint(e))),
        other => other.transpose()?,
    };
    Ok(Step::Deploy(Box::new(Deploy {
        path,
        dir_id,
        missing_dirs,
        dir_mode: dir_mode(source),
        desired: want.desired,
        observed,
        decision,
        expect,
        content: want.content,
        file_mode,
        file_owner,
        cache,
        record: want.record,
        detail,
        unwritable,
        sudo,
    })))
}

/// The detail of a destination that the plan could not read.
const COMPARED: &str = "not readable by you; compared with the state";

/// The hash that the state recorded for a destination that the plan could
/// not read (`Deploy::expect`); `None` for any other destination.
fn expected(observed: &Observed, record: Option<&Record>) -> Option<Hash> {
    match (observed, recorded(record)) {
        (Observed::Unreadable { .. } | Observed::Hidden, Recorded::Copy(hash, _)) => Some(hash.clone()),
        _ => None,
    }
}

/// The exact mode of each directory that rustow creates for `source`
/// (the umask does not count): 0700 for an encrypted home source and in
/// `~/.ssh` and `~/.gnupg`, else 0755. A system directory stays readable
/// for the programs that read its files; each file's own mode protects it.
pub fn dir_mode(source: &Source) -> u32 {
    let private_home = matches!(source.dest.components().next(), Some(".ssh" | ".gnupg"));
    match source.scope {
        Scope::Home if private_home || source.mode.backend().is_some() => 0o700,
        _ => 0o755,
    }
}

/// Decision for a cache entry behind a symlink, or behind the recorded
/// symlink: a change rustow did not make is a user edit (conflict).
fn plan_cache(path: PathBuf, bytes: Zeroizing<Vec<u8>>, record: Option<&Record>) -> Result<CacheWrite> {
    let observed = fsops::inspect(&path)?;
    let hash = Hash::of(&bytes);
    let desired = Desired::File {
        hash: hash.clone(),
        meta: FileMeta::default(),
    };
    let previous = record
        .and_then(|r| r.applied_hash.as_ref())
        .map_or(Recorded::None, |h| Recorded::Copy(h, None));
    let decision = decide(&desired, &observed, previous);
    Ok(CacheWrite {
        path,
        hash,
        content: Content::Generated(bytes),
        observed,
        decision,
    })
}

fn broken_link_detail(path: &Path, observed: &Observed, decision: Decision) -> Option<String> {
    let Observed::Symlink(text) = observed else {
        return None;
    };
    let dangling = path.parent().is_some_and(|p| fs::metadata(p.join(text)).is_err());
    (dangling && matches!(decision, Decision::Conflict(_))).then(|| format!("broken symlink to {}", text.display()))
}

/// Desired state of one source's destination at `path`. A link or a plain
/// copy only hashes its source (streamed); a decrypted or rendered source
/// is read whole.
fn want(ctx: &Context, source: &Source, path: &Path) -> std::result::Result<Want, String> {
    let source_abs = ctx.root.join(source.path.as_path());
    match &source.mode {
        Mode::Link => Ok(want_link(
            path,
            &source_abs,
            base_record(source, link_hash(&source_abs)?),
        )),
        Mode::FileCopy(meta) => want_file_copy(source, source_abs, meta),
        Mode::DecryptLink(backend) | Mode::DecryptCopy(backend, _) => {
            let (bytes, record) = read_source(source, &source_abs)?;
            let plaintext = plaintext(Some(*backend), source, bytes, ctx)?;
            transformed(ctx, source, path, plaintext, record)
        }
        Mode::TemplateLink(backend) | Mode::TemplateCopy(backend, _) => {
            let (bytes, record) = read_source(source, &source_abs)?;
            want_template(ctx, source, path, *backend, bytes, record)
        }
    }
}

/// The hash of a link's source (streamed). A folded directory has no
/// content of its own.
fn link_hash(abs: &Path) -> std::result::Result<Hash, String> {
    match abs.is_dir() {
        true => Ok(Hash::of(b"")),
        false => fsops::hash_file(abs).map(|(hash, _)| hash).map_err(|e| e.to_string()),
    }
}

/// The whole source that is decrypted or rendered, and its base record.
fn read_source(source: &Source, abs: &Path) -> std::result::Result<(Vec<u8>, Record), String> {
    let bytes = fsops::read_file(abs).map_err(|e| e.to_string())?;
    let record = base_record(source, Hash::of(&bytes));
    Ok((bytes, record))
}

/// The record of a source before any mode-specific field is filled in.
fn base_record(source: &Source, source_hash: Hash) -> Record {
    Record {
        source: source.path.clone(),
        scope: source.scope,
        mode: source.mode.label().to_owned(),
        backend: source.mode.backend(),
        source_hash,
        applied_hash: None,
        render_id: None,
        link_target: None,
        cache_path: None,
        meta: None,
        folded_dir: false,
    }
}

/// A symlink straight to the repository source.
fn want_link(path: &Path, source_abs: &Path, record: Record) -> Want {
    let text = link_text(path, source_abs);
    let record = Record {
        link_target: Some(text.clone()),
        ..record
    };
    Want {
        desired: Desired::Symlink(text),
        content: None,
        file_mode: 0o644,
        cache: None,
        record,
    }
}

/// A plain copy of the repository source, by reference: the plan keeps its
/// hash and length. Without an explicit mode, it gets the mode of the source.
fn want_file_copy(source: &Source, source_abs: PathBuf, meta: &Metadata) -> std::result::Result<Want, String> {
    let meta = resolve_meta(meta)?;
    let mode = fs::symlink_metadata(&source_abs).map_or(0o644, |m| m.permissions().mode() & 0o777);
    // Group write was safe on the source only in the user's private group.
    let mode = if source.scope == Scope::Root {
        mode & !0o022
    } else {
        mode
    };
    let (hash, len) = fsops::hash_file(&source_abs).map_err(|e| e.to_string())?;
    let record = Record {
        applied_hash: Some(hash.clone()),
        meta: Some(meta),
        ..base_record(source, hash.clone())
    };
    let desired = Desired::File { hash, meta };
    Ok(Want {
        desired,
        content: Some(Content::Source { path: source_abs, len }),
        file_mode: mode,
        cache: None,
        record,
    })
}

/// A template, decrypted first when encrypted, then rendered.
fn want_template(
    ctx: &Context,
    source: &Source,
    path: &Path,
    backend: Option<Backend>,
    bytes: Vec<u8>,
    record: Record,
) -> std::result::Result<Want, String> {
    // Encrypted templates are decrypted (and authenticated) before rendering.
    let plaintext = plaintext(backend, source, bytes, ctx)?;
    let text = template::text(source.path.as_str(), &plaintext)?;
    let context = template::context(&ctx.config.vars, &ctx.host, &ctx.home_target);
    // Only plaintext templates have a meta block (it was read at discovery).
    let rendered = match backend {
        Some(_) => template::render(source.path.as_str(), text, &context)?,
        None => template::render_plain(source.path.as_str(), text, &context)?,
    };
    let record = Record {
        render_id: Some(template::render_id(&plaintext, &context)),
        ..record
    };
    // Only the output stays in memory until the write.
    drop(plaintext);
    transformed(ctx, source, path, Zeroizing::new(rendered.into_bytes()), record)
}

/// The bytes of a source, decrypted when `backend` is set. It takes the
/// file bytes, so the ciphertext is freed before the caller goes on.
fn plaintext(
    backend: Option<Backend>,
    source: &Source,
    bytes: Vec<u8>,
    ctx: &Context,
) -> std::result::Result<Zeroizing<Vec<u8>>, String> {
    match backend {
        Some(b) => crypto::decrypt(b, &source.path, &bytes, ctx),
        None => Ok(Zeroizing::new(bytes)),
    }
}

/// Desired state for rendered or decrypted content: a symlink to the
/// cache entry, or a copy with explicit metadata. A copy records no cache
/// entry; `cache` names it only to guard an edit made through an old link
/// (`deploy_step`).
fn transformed(
    ctx: &Context,
    source: &Source,
    path: &Path,
    content: Zeroizing<Vec<u8>>,
    record: Record,
) -> std::result::Result<Want, String> {
    let cache_path = cache::entry(ctx, source).ok_or("this mode has no cache entry")?;
    let hash = Hash::of(&content);
    let record = Record {
        applied_hash: Some(hash.clone()),
        ..record
    };
    if let Some(meta) = source.mode.metadata() {
        let meta = resolve_meta(meta)?;
        let file_mode = if source.mode.backend().is_some() { 0o600 } else { 0o644 };
        let record = Record {
            meta: Some(meta),
            ..record
        };
        let cache = Some((cache_path, content.clone()));
        Ok(Want {
            desired: Desired::File { hash, meta },
            content: Some(Content::Generated(content)),
            file_mode,
            cache,
            record,
        })
    } else {
        let text = link_text(path, &cache_path);
        let record = Record {
            link_target: Some(text.clone()),
            cache_path: Some(cache_path.clone()),
            ..record
        };
        let cache = Some((cache_path, content));
        Ok(Want {
            desired: Desired::Symlink(text),
            content: None,
            file_mode: 0o600,
            cache,
            record,
        })
    }
}

/// Resolves owner and group names to ids on this system.
fn resolve_meta(meta: &Metadata) -> std::result::Result<FileMeta, String> {
    Ok(FileMeta {
        mode: meta.mode,
        uid: meta.owner.as_ref().map(|o| resolve_id(o, false)).transpose()?,
        gid: meta.group.as_ref().map(|g| resolve_id(g, true)).transpose()?,
    })
}

/// Resolves a user (a group when `group`), by name or id, to an id on
/// this system. The planner and `check` both use it.
pub fn resolve_id(owner: &Owner, group: bool) -> std::result::Result<u32, String> {
    let name = match owner {
        Owner::Id(id) => return Ok(*id),
        Owner::Name(name) => name,
    };
    let id = match group {
        true => nix::unistd::Group::from_name(name)
            .ok()
            .flatten()
            .map(|g| g.gid.as_raw()),
        false => nix::unistd::User::from_name(name)
            .ok()
            .flatten()
            .map(|u| u.uid.as_raw()),
    };
    id.ok_or_else(|| format!("unknown {} '{name}'", if group { "group" } else { "user" }))
}

/// Error text, with a hint when the cause is missing permission.
pub fn with_privilege_hint(err: Error) -> String {
    match &err {
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied => {
            format!("{err}; elevated privileges may be required")
        }
        _ => err.to_string(),
    }
}

/// One managed destination to remove.
#[derive(Debug)]
pub struct Removal {
    pub source: RelPath,
    pub mode: String,
    /// State key.
    pub dest: PathBuf,
    /// Real path.
    pub path: PathBuf,
    pub verdict: Verdict,
    /// A system file that the user cannot remove: the sudo helper removes it.
    pub sudo: bool,
}

#[derive(Debug)]
pub enum Verdict {
    /// Remove the object, which must still look like `observed`, from its
    /// directory `dir_id` (as at planning). A file that the plan could not
    /// read must hold `expect`, the recorded content (`Deploy::expect`).
    Remove {
        observed: Observed,
        dir_id: DirId,
        expect: Option<Hash>,
    },
    /// Already gone: only forget the record.
    Forget,
    /// Changed since rustow created it: left in place.
    Keep(String),
    /// rustow could not look at it: this item fails, the others go on.
    Fail(String),
}

/// Plans removal of recorded destinations whose source matches `args`
/// (repository-relative prefixes; all when empty) and whose mode the
/// selector covers. Sources that no longer exist are included. A selected
/// record under another target is not removed: it comes back as a warning.
pub fn plan_removal(
    ctx: &Context,
    args: &[String],
    selector: Selector,
    state: &State,
) -> Result<(Vec<Removal>, Vec<Skipped>)> {
    let prefixes = parse_prefixes(ctx, args)?;
    let elsewhere = under_other_targets(ctx, &prefixes, selector, state);
    let mut out = Vec::new();
    for (dest, record) in &state.entries {
        let Ok(rel) = dest.strip_prefix(ctx.target_root(record.scope)) else {
            continue;
        };
        if selects(&prefixes, selector, record) {
            out.push(removal(ctx, dest, record, rel, &state.created_dirs));
        }
    }
    if out.is_empty() && elsewhere.is_empty() && !prefixes.is_empty() {
        let list: Vec<&str> = prefixes.iter().map(RelPath::as_str).collect();
        return Err(Error::Usage(format!(
            "nothing deployed by rustow matches {}",
            list.join(", ")
        )));
    }
    Ok((out, elsewhere))
}

/// The matching `[[global_rules]]` entry that ignores the source of
/// `record`: its destination is not for this host.
pub fn unwanted_by<'c>(ctx: &'c Context, record: &Record) -> Option<&'c str> {
    ctx.ignore.ignoring_rule(&record.source, record.folded_dir)
}

/// The recorded destinations under the current targets, at or below
/// `prefixes` (all when empty) and in a mode of `selector`, that are not
/// for this host (`unwanted_by`), each with the rule that ignores it. A
/// destination that a current source deploys to is that source's: the
/// plan replaces it, so it is not unwanted.
pub fn unwanted<'s, 'c>(
    ctx: &'c Context,
    discovery: &Discovery,
    prefixes: &[RelPath],
    selector: Selector,
    state: &'s State,
) -> Vec<(&'s PathBuf, &'s Record, &'c str)> {
    let taken: HashSet<PathBuf> = discovery.sources.iter().map(|s| ctx.dest_path(s)).collect();
    (state.entries.iter())
        .filter(|(dest, r)| dest.starts_with(ctx.target_root(r.scope)) && selects(prefixes, selector, r))
        .filter(|(dest, _)| !taken.contains(*dest))
        .filter_map(|(dest, r)| Some((dest, r, unwanted_by(ctx, r)?)))
        .collect()
}

/// Plans removal of the destinations that are not for this host
/// (`unwanted`) and that `args` and `selector` select.
pub fn plan_unwanted(
    ctx: &Context,
    discovery: &Discovery,
    args: &[String],
    selector: Selector,
    state: &State,
) -> Result<Vec<Removal>> {
    let prefixes = parse_prefixes(ctx, args)?;
    Ok(unwanted(ctx, discovery, &prefixes, selector, state)
        .into_iter()
        .filter_map(|(dest, record, _)| {
            let rel = dest.strip_prefix(ctx.target_root(record.scope)).ok()?;
            Some(removal(ctx, dest, record, rel, &state.created_dirs))
        })
        .collect())
}

/// A warning for each record that `args` select (all when empty) and whose
/// destination is not under the current target of its scope: with these
/// targets, no command shows or removes it.
pub fn other_targets(ctx: &Context, args: &[String], state: &State) -> Result<Vec<Skipped>> {
    Ok(under_other_targets(
        ctx,
        &parse_prefixes(ctx, args)?,
        Selector::All,
        state,
    ))
}

fn under_other_targets(ctx: &Context, prefixes: &[RelPath], selector: Selector, state: &State) -> Vec<Skipped> {
    (state.entries.iter())
        .filter(|(dest, r)| !dest.starts_with(ctx.target_root(r.scope)) && selects(prefixes, selector, r))
        .map(|(dest, r)| other_target(dest, r))
        .collect()
}

/// The record is at or below one of `prefixes` (all when empty), in a mode of `selector`.
fn selects(prefixes: &[RelPath], selector: Selector, record: &Record) -> bool {
    (prefixes.is_empty() || prefixes.iter().any(|p| record.source.starts_with(p)))
        && selector.includes_label(&record.mode)
}

/// The warning for a record under another target, with the command that
/// removes it. That target is `dest` without the components of the
/// destination below its target, as many as the source has below its scope.
fn other_target(dest: &Path, record: &Record) -> Skipped {
    let (flag, below) = match record.scope {
        Scope::Home => ("--target", record.source.components().count()),
        Scope::Root => ("--root-target", record.source.components().count() - 1),
    };
    let target = (dest.ancestors().nth(below)).map_or_else(|| "<target>".into(), |t| t.display().to_string());
    Skipped {
        path: record.source.clone(),
        reason: format!(
            "deployed to {}, which is not under the current target; `rustow {flag} {target} undeploy {}` removes it",
            dest.display(),
            record.source
        ),
        kind: SkipKind::NoSource,
    }
}

/// The removal of the recorded destination `dest` (`rel` below its target
/// root). An error while rustow looks at it fails this item only. A system
/// file stays while `untrusted_system` fails: another user chose it.
fn removal(ctx: &Context, dest: &Path, record: &Record, rel: &Path, created: &BTreeSet<PathBuf>) -> Removal {
    let untrusted = (record.scope == Scope::Root)
        .then(|| untrusted_system(ctx, &record.source))
        .flatten();
    let (path, verdict) = match (untrusted, observe_recorded(ctx, record, dest, rel)) {
        (Some(why), _) => (
            dest.to_path_buf(),
            Verdict::Keep(format!(
                "untrusted source: {why}; another user can change what rustow removes as root"
            )),
        ),
        (None, Ok((path, found))) => (path, removal_verdict(found, record)),
        (None, Err(e)) => (dest.to_path_buf(), Verdict::Fail(with_privilege_hint(e))),
    };
    let sudo = removal_needs_sudo(record.scope, &verdict, &path, created);
    Removal {
        source: record.source.clone(),
        mode: shown_label(&record.mode, record.backend),
        dest: dest.to_path_buf(),
        path,
        verdict,
        sudo,
    }
}

/// Parses removal arguments into source prefixes; `.` means everything.
fn parse_prefixes(ctx: &Context, args: &[String]) -> Result<Vec<RelPath>> {
    let mut prefixes = Vec::new();
    for arg in args.iter().filter(|a| !matches!(a.as_str(), "." | "./")) {
        let rel = RelPath::parse(arg)?;
        if ctx.ignore.is_reserved(&rel, ctx.root.join(rel.as_path()).is_dir()) {
            return Err(Error::Usage(format!(
                "'{rel}' is reserved by rustow and is never deployed"
            )));
        }
        prefixes.push(rel);
    }
    Ok(prefixes)
}

/// Pure: whether a recorded destination may be removed, given its
/// directory and what is there now (`None`: no usable directory).
fn removal_verdict(found: Option<(DirId, Observed)>, record: &Record) -> Verdict {
    let Some((dir_id, observed)) = found else {
        return Verdict::Forget;
    };
    let remove = |observed, expect| Verdict::Remove {
        observed,
        dir_id,
        expect,
    };
    match (&observed, recorded(Some(record))) {
        (Observed::Missing, _) => Verdict::Forget,
        (Observed::Symlink(t), Recorded::Link(ours)) if t == ours => remove(observed, None),
        (Observed::File { hash, .. }, Recorded::Copy(ours, _)) if hash == ours => remove(observed, None),
        (Observed::Unreadable { .. } | Observed::Hidden, Recorded::Copy(ours, _)) => {
            remove(observed, Some(ours.clone()))
        }
        // The user replaced rustow's folded link: nothing there is rustow's any more.
        _ if record.folded_dir => Verdict::Forget,
        _ => Verdict::Keep("destination changed since rustow deployed it; left in place".into()),
    }
}

/// Real path of a recorded destination, the identity of its directory and
/// what is there now; only the path when its directory is not usable. A
/// directory inside the repository or its cache is not usable: what is
/// there is a source or a cache entry, never what rustow deployed.
fn observe_recorded(
    ctx: &Context,
    record: &Record,
    dest: &Path,
    rel: &Path,
) -> Result<(PathBuf, Option<(DirId, Observed)>)> {
    let rel = RelPath::parse(&rel.to_string_lossy())?;
    match fsops::parent_state(ctx.target_root(record.scope), &rel, geteuid().as_raw())? {
        ParentState::Ready { dir: parent, .. }
            if parent.starts_with(&ctx.root) || parent.starts_with(&ctx.cache_dir) =>
        {
            Ok((dest.to_path_buf(), None))
        }
        ParentState::Ready { dir: parent, id } => {
            let path = parent.join(rel.file_name());
            let observed = fsops::inspect(&path)?;
            Ok((path, Some((id, observed))))
        }
        _ => Ok((dest.to_path_buf(), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    #[test]
    fn a_record_under_another_target_names_that_target() {
        let record = |path: &str, scope| {
            let path = RelPath::parse(path).unwrap();
            let source = Source {
                dest: path.clone(),
                path,
                scope,
                mode: Mode::Link,
            };
            base_record(&source, Hash::of(b""))
        };
        let home = other_target(Path::new("/old/.config/a/x"), &record(".config/a/x.tmpl", Scope::Home));
        assert!(
            home.reason.contains("`rustow --target /old undeploy .config/a/x.tmpl`"),
            "{}",
            home.reason
        );
        let root = other_target(Path::new("/r/etc/x"), &record("rustowroot/etc/x", Scope::Root));
        assert!(
            root.reason
                .contains("`rustow --root-target /r undeploy rustowroot/etc/x`"),
            "{}",
            root.reason
        );
        let short = other_target(Path::new("/x"), &record("a/b", Scope::Home));
        assert!(
            short.reason.contains("--target <target> undeploy a/b"),
            "{}",
            short.reason
        );
    }

    #[test]
    fn dropped_content_keeps_its_size_and_cannot_be_read() {
        let mut content = Content::Generated(Zeroizing::new(b"secret".to_vec()));
        content.drop_bytes();
        assert_eq!(content.size(), 6);
        assert_eq!(content.open().err().unwrap().to_string(), NOT_KEPT);
        assert_eq!(content.read().unwrap_err().to_string(), NOT_KEPT);
        let mut source = Content::Source {
            path: "/x".into(),
            len: 2,
        };
        source.drop_bytes();
        assert!(
            matches!(source, Content::Source { len: 2, .. }),
            "a source keeps no bytes"
        );
    }

    #[test]
    fn new_directories_are_private_only_for_home_secrets() {
        let source = |scope, dest: &str, mode| Source {
            path: RelPath::parse(dest).unwrap(),
            scope,
            dest: RelPath::parse(dest).unwrap(),
            mode,
        };
        let age = || Mode::DecryptLink(Backend::Age);
        assert_eq!(dir_mode(&source(Scope::Home, ".config/a/x", Mode::Link)), 0o755);
        assert_eq!(dir_mode(&source(Scope::Home, ".config/a/x", age())), 0o700);
        assert_eq!(dir_mode(&source(Scope::Home, ".ssh/config", Mode::Link)), 0o700);
        assert_eq!(dir_mode(&source(Scope::Home, ".gnupg/a/b", Mode::Link)), 0o700);
        assert_eq!(dir_mode(&source(Scope::Home, "x/.ssh/y", Mode::Link)), 0o755);
        assert_eq!(dir_mode(&source(Scope::Root, "etc/a/x", age())), 0o755);
        assert_eq!(dir_mode(&source(Scope::Root, ".ssh/x", Mode::Link)), 0o755);
    }

    #[test]
    fn only_a_changing_system_file_needs_sudo() {
        let why = || Some("cannot write".to_owned());
        let me = (
            Some(nix::unistd::geteuid().as_raw()),
            Some(nix::unistd::getegid().as_raw()),
        );
        let other = (Some(me.0.unwrap() + 1), me.1);
        let not_mine = (me.1.unwrap() + 1..).find(|g| !my_group(*g));
        let other_group = (me.0, not_mine);
        assert_eq!(
            needs_sudo(Scope::Root, Create, why(), (None, None), false),
            (None, true)
        );
        assert_eq!(needs_sudo(Scope::Root, Update, None, other, false), (None, true));
        assert_eq!(
            needs_sudo(Scope::Root, FixMetadata, None, other_group, false),
            (None, true)
        );
        let replace = Conflict(super::Conflict::Modified);
        assert_eq!(needs_sudo(Scope::Root, replace, why(), me, false), (None, true));
        assert_eq!(needs_sudo(Scope::Root, Create, None, me, false), (None, false));
        assert_eq!(needs_sudo(Scope::Root, UpToDate, why(), other, false), (why(), false));
        assert_eq!(needs_sudo(Scope::Root, Adopt, None, other, false), (None, false));
        let blocked = Conflict(super::Conflict::Directory);
        assert_eq!(needs_sudo(Scope::Root, blocked, why(), other, false), (why(), false));
        assert_eq!(
            needs_sudo(Scope::Home, Create, why(), other, false),
            (why(), false),
            "home never"
        );
        // Only root may read it: the helper checks it.
        assert_eq!(needs_sudo(Scope::Root, Update, None, me, true), (None, true));
        assert_eq!(needs_sudo(Scope::Root, UpToDate, None, me, true), (None, false));
        assert_eq!(needs_sudo(Scope::Home, Update, None, me, true), (None, false));
    }

    fn h(s: &str) -> Hash {
        Hash::of(s.as_bytes())
    }

    fn file(s: &str) -> Observed {
        Observed::File {
            hash: h(s),
            mode: 0o644,
            uid: 1000,
            gid: 1000,
        }
    }

    fn want_file(s: &str) -> Desired {
        Desired::File {
            hash: h(s),
            meta: FileMeta::default(),
        }
    }

    fn want_link(t: &str) -> Desired {
        Desired::Symlink(t.into())
    }

    fn link(t: &str) -> Observed {
        Observed::Symlink(t.into())
    }

    #[test]
    fn missing_is_create_for_both_kinds() {
        assert_eq!(decide(&want_link("a"), &Observed::Missing, Recorded::None), Create);
        assert_eq!(
            decide(&want_file("a"), &Observed::Missing, Recorded::Copy(&h("old"), None)),
            Create
        );
    }

    #[test]
    fn dir_and_special_always_conflict() {
        for d in [want_link("a"), want_file("a")] {
            assert_eq!(
                decide(&d, &Observed::Dir, Recorded::None),
                Conflict(super::Conflict::Directory)
            );
            assert_eq!(
                decide(&d, &Observed::Other, Recorded::Copy(&h("a"), None)),
                Conflict(super::Conflict::Special)
            );
        }
    }

    #[test]
    fn symlink_cases() {
        let t = PathBuf::from("dot/x");
        assert_eq!(
            decide(&want_link("dot/x"), &link("dot/x"), Recorded::Link(&t)),
            UpToDate
        );
        assert_eq!(decide(&want_link("dot/x"), &link("dot/x"), Recorded::None), Adopt);
        let old = PathBuf::from("dot/old");
        assert_eq!(
            decide(&want_link("dot/x"), &link("dot/old"), Recorded::Link(&old)),
            Update
        );
        assert_eq!(
            decide(&want_link("dot/x"), &link("elsewhere"), Recorded::Link(&old)),
            Conflict(super::Conflict::Modified)
        );
        assert_eq!(
            decide(&want_link("dot/x"), &link("dot/old"), Recorded::None),
            Conflict(super::Conflict::Unmanaged)
        );
    }

    #[test]
    fn file_to_symlink_is_conflict_even_if_unmodified() {
        assert_eq!(
            decide(&want_link("dot/x"), &file("a"), Recorded::Copy(&h("a"), None)),
            Conflict(super::Conflict::FileToSymlink)
        );
        assert_eq!(
            decide(&want_link("dot/x"), &file("b"), Recorded::Copy(&h("a"), None)),
            Conflict(super::Conflict::Modified)
        );
        assert_eq!(
            decide(&want_link("dot/x"), &file("a"), Recorded::None),
            Conflict(super::Conflict::Unmanaged)
        );
    }

    #[test]
    fn our_symlink_to_file_is_update() {
        let t = PathBuf::from("dot/x");
        assert_eq!(decide(&want_file("a"), &link("dot/x"), Recorded::Link(&t)), Update);
        assert_eq!(
            decide(&want_file("a"), &link("other"), Recorded::Link(&t)),
            Conflict(super::Conflict::Modified)
        );
        assert_eq!(
            decide(&want_file("a"), &link("dot/x"), Recorded::None),
            Conflict(super::Conflict::Unmanaged)
        );
    }

    #[test]
    fn copy_cases() {
        assert_eq!(
            decide(&want_file("a"), &file("a"), Recorded::Copy(&h("a"), None)),
            UpToDate
        );
        // Unrecorded but identical: adopt.
        assert_eq!(decide(&want_file("a"), &file("a"), Recorded::None), Adopt);
        // Source changed, destination untouched: outdated, safe update.
        assert_eq!(
            decide(&want_file("new"), &file("old"), Recorded::Copy(&h("old"), None)),
            Update
        );
        // Destination changed (source same or changed): modified.
        assert_eq!(
            decide(&want_file("a"), &file("edited"), Recorded::Copy(&h("a"), None)),
            Conflict(super::Conflict::Modified)
        );
        assert_eq!(
            decide(&want_file("new"), &file("edited"), Recorded::Copy(&h("a"), None)),
            Conflict(super::Conflict::Modified)
        );
        assert_eq!(
            decide(&want_file("a"), &file("b"), Recorded::None),
            Conflict(super::Conflict::Unmanaged)
        );
    }

    #[test]
    fn rewritten_copies_keep_owner_unless_set_explicitly() {
        let me = 1000;
        let owner = |o: &Observed, d: &Desired| kept_owner(o, d, others_file(o, d, me));
        let mode = |o: &Observed, w: &Want| file_mode_for(o, w, others_file(o, &w.desired, me));
        let existing = Observed::File {
            hash: h("old"),
            mode: 0o640,
            uid: 0,
            gid: 1000,
        };
        let plain = want_file("new");
        assert_eq!(
            owner(&existing, &plain),
            (Some(0), Some(1000)),
            "an update keeps root:group"
        );
        let explicit = Desired::File {
            hash: h("new"),
            meta: FileMeta {
                mode: None,
                uid: Some(5),
                gid: None,
            },
        };
        assert_eq!(owner(&existing, &explicit), (Some(5), Some(1000)));
        assert_eq!(
            owner(&Observed::Missing, &plain),
            (None, None),
            "new files belong to the runner"
        );
        assert_eq!(owner(&existing, &want_link("t")), (None, None));
        let others = Observed::File {
            hash: h("old"),
            mode: 0o660,
            uid: 4242,
            gid: 4242,
        };
        assert_eq!(
            owner(&others, &plain),
            (None, None),
            "another user's file gives no owner or group"
        );
        let root_owner = Desired::File {
            hash: h("new"),
            meta: FileMeta {
                mode: None,
                uid: Some(0),
                gid: None,
            },
        };
        assert_eq!(owner(&others, &root_owner), (Some(0), None));
        let mut kept = want_with(plain.clone());
        assert_eq!(mode(&others, &kept), 0o644, "not the mode of another user's file");
        assert_eq!(mode(&existing, &kept), 0o640, "a root file keeps its mode");
        kept.file_mode = 0o600;
        assert_eq!(mode(&others, &kept), 0o600);
    }

    fn want_with(desired: Desired) -> Want {
        Want {
            desired,
            content: None,
            file_mode: 0o644,
            cache: None,
            record: Record {
                source: RelPath::parse("a").unwrap(),
                scope: Scope::Root,
                mode: String::new(),
                backend: None,
                source_hash: h("a"),
                applied_hash: None,
                render_id: None,
                link_target: None,
                cache_path: None,
                meta: None,
                folded_dir: false,
            },
        }
    }

    /// Another user who owns the file can hold it open: a metadata change
    /// then writes a new inode instead of changing that one in place.
    #[test]
    fn a_file_that_another_user_owns_gets_a_new_inode() {
        let me = 1000;
        let owned = |uid| Observed::File {
            hash: h("a"),
            mode: 0o644,
            uid,
            gid: uid,
        };
        let step = |d, o: &Observed| not_in_place(d, others_file(o, &want_file("a"), me));
        assert_eq!(step(FixMetadata, &owned(4242)), Update);
        let unreadable = Observed::Unreadable {
            mode: 0o600,
            uid: 4242,
            gid: 4242,
        };
        assert_eq!(step(FixMetadata, &unreadable), Update);
        assert_eq!(step(FixMetadata, &owned(me)), FixMetadata);
        assert_eq!(step(FixMetadata, &owned(0)), FixMetadata, "root's own file");
        assert_eq!(step(Adopt, &owned(4242)), Update, "never adopt it");
        assert_eq!(step(Adopt, &owned(me)), Adopt);
        assert_eq!(step(Adopt, &owned(0)), Adopt);
        let configured = Desired::File {
            hash: h("a"),
            meta: FileMeta {
                mode: None,
                uid: Some(4242),
                gid: None,
            },
        };
        assert!(!others_file(&owned(4242), &configured, me), "the configured owner");
        assert!(others_file(&owned(4243), &configured, me));
        assert!(!others_file(&Observed::Missing, &want_file("a"), me));
        assert!(!others_file(&Observed::Hidden, &want_file("a"), me));
        assert!(!others_file(&link("t"), &want_file("a"), me));
    }

    #[test]
    fn meta_only_change_is_fix_metadata() {
        let want = Desired::File {
            hash: h("a"),
            meta: FileMeta {
                mode: Some(0o600),
                uid: None,
                gid: None,
            },
        };
        assert_eq!(decide(&want, &file("a"), Recorded::Copy(&h("a"), None)), FixMetadata);
        assert_eq!(decide(&want, &file("a"), Recorded::None), FixMetadata);
        let ok = Observed::File {
            hash: h("a"),
            mode: 0o600,
            uid: 1,
            gid: 1,
        };
        assert_eq!(decide(&want, &ok, Recorded::Copy(&h("a"), None)), UpToDate);
    }

    /// Only the state tells what is in a directory that the user cannot
    /// search: the recorded content and metadata.
    #[test]
    fn a_hidden_destination_is_compared_with_the_record() {
        let meta = FileMeta {
            mode: Some(0o440),
            ..FileMeta::default()
        };
        let want = Desired::File { hash: h("a"), meta };
        let (a, b, t) = (h("a"), h("b"), PathBuf::from("t"));
        let hidden = |r| decide(&want, &Observed::Hidden, r);
        assert_eq!(hidden(Recorded::None), Create);
        assert_eq!(hidden(Recorded::Copy(&a, Some(&meta))), UpToDate);
        assert_eq!(hidden(Recorded::Copy(&a, None)), Update, "metadata not recorded");
        assert_eq!(hidden(Recorded::Copy(&b, Some(&meta))), Update);
        assert_eq!(hidden(Recorded::Link(&t)), Conflict(super::Conflict::Modified));
    }

    #[test]
    fn case_probe_compares_the_swapped_name_with_the_real_one() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().canonicalize().unwrap().join("home");
        fs::create_dir(&dir).unwrap();
        // HOME already exists only where the temp filesystem ignores case (macOS by default).
        if !dir.with_file_name("HOME").exists() {
            assert!(!case_insensitive(&dir), "no HOME next to home");
            // A swapped-case name that reaches the same directory is what a case-insensitive filesystem shows.
            std::os::unix::fs::symlink(&dir, dir.with_file_name("HOME")).unwrap();
        }
        assert!(case_insensitive(&dir));
        fs::create_dir(dir.join("42")).unwrap();
        assert!(
            case_insensitive(&dir.join("42")),
            "'42' has no letter, so 'home' decides"
        );
        assert!(!case_insensitive(Path::new("/")), "no letter to swap");
    }

    #[test]
    fn conflict_resolvability() {
        assert!(super::Conflict::Unmanaged.resolvable());
        assert!(super::Conflict::Modified.resolvable());
        assert!(super::Conflict::FileToSymlink.resolvable());
        assert!(!super::Conflict::Directory.resolvable());
        assert!(!super::Conflict::Special.resolvable());
    }

    /// The root target holds the home target here, so `rustowroot/home/X`
    /// and the home source `x` meet only where the target ignores case.
    #[test]
    fn overlapping_targets_collide_by_case_only_where_case_is_ignored() {
        let source = |path: &str, scope, dest: &str| Source {
            path: RelPath::parse(path).unwrap(),
            scope,
            dest: RelPath::parse(dest).unwrap(),
            mode: Mode::Link,
        };
        let discovery = Discovery {
            sources: vec![
                source("rustowroot/home/X", Scope::Root, "home/X"),
                source("x", Scope::Home, "x"),
            ],
            ..Default::default()
        };
        let dest_path = |s: &Source| match s.scope {
            Scope::Home => Path::new("/t/home").join(s.dest.as_path()),
            Scope::Root => Path::new("/t").join(s.dest.as_path()),
        };
        assert!(collision_details(&discovery, dest_path, |_| false).is_empty());
        let collided = collision_details(&discovery, dest_path, |_| true);
        let want = "sources rustowroot/home/X, x map to the same destination '/t/home/X'";
        assert_eq!(collided.len(), 2, "{collided:?}");
        assert!(collided.values().all(|d| d == want), "{collided:?}");
    }

    /// The owner resolves as a user and the group as a group: a name that
    /// names only a group fails as owner and works as group.
    #[test]
    fn resolve_meta_looks_up_owner_as_user_and_group_as_group() {
        use nix::unistd::{Group, User};
        let Some(name) = ["wheel", "users", "staff"]
            .into_iter()
            .find(|n| matches!(Group::from_name(n), Ok(Some(_))) && matches!(User::from_name(n), Ok(None)))
        else {
            eprintln!("SKIP: no group without a user of the same name");
            return;
        };
        let gid = Group::from_name(name).unwrap().unwrap().gid.as_raw();
        let meta = |owner: Option<&str>, group: Option<&str>| Metadata {
            mode: None,
            owner: owner.map(|n| Owner::Name(n.into())),
            group: group.map(|n| Owner::Name(n.into())),
        };
        assert_eq!(resolve_meta(&meta(None, Some(name))).unwrap().gid, Some(gid));
        assert!(resolve_meta(&meta(Some(name), None)).is_err());
    }

    /// The deploy of a link to content `new` over `observed`.
    fn over(decision: Decision, observed: Observed) -> Plan {
        let dir = tempfile::tempdir().unwrap();
        let mut d = crate::execute::tests::create(&dir.path().join("a"), Desired::Symlink("t".into()), None);
        d.record.source_hash = Hash::of(b"new");
        (d.decision, d.observed) = (decision, observed);
        let path = RelPath::parse("a").unwrap();
        Plan {
            items: vec![PlanItem {
                source: Source {
                    dest: path.clone(),
                    path,
                    scope: Scope::Home,
                    mode: Mode::Link,
                },
                dest: "/h/a".into(),
                step: Step::Deploy(Box::new(d)),
                policy: Policy::Skip,
            }],
        }
    }

    fn deploy_of(plan: &mut Plan) -> &mut Deploy {
        match &mut plan.items[0].step {
            Step::Deploy(d) => d,
            step => panic!("{step:?}"),
        }
    }

    #[test]
    fn replace_identical_accepts_only_the_content_that_would_be_deployed() {
        use super::Conflict as C;
        for (before, observed, after) in [
            (Conflict(C::Unmanaged), file("new"), Update),
            (Conflict(C::Modified), file("new"), Update),
            (Conflict(C::FileToSymlink), file("new"), Update),
            (Conflict(C::Unmanaged), file("other"), Conflict(C::Unmanaged)),
            (
                Conflict(C::Unmanaged),
                Observed::Symlink("new".into()),
                Conflict(C::Unmanaged),
            ),
            (Conflict(C::Directory), Observed::Dir, Conflict(C::Directory)),
            (Adopt, file("new"), Adopt),
            (Create, Observed::Missing, Create),
        ] {
            let mut plan = over(before, observed);
            plan.replace_identical();
            assert_eq!(deploy_of(&mut plan).decision, after, "{before:?}");
        }
    }

    /// A rendered file compares with the render, not with the template,
    /// and an edited cache entry stays a conflict.
    #[test]
    fn replace_identical_compares_the_rendered_content_and_keeps_a_cache_conflict() {
        let edited = Conflict(super::Conflict::Modified);
        let mut plan = over(Conflict(super::Conflict::Unmanaged), file("rendered"));
        let d = deploy_of(&mut plan);
        d.record.applied_hash = Some(Hash::of(b"rendered"));
        d.cache = Some(CacheWrite {
            path: "/c/a".into(),
            hash: Hash::of(b"rendered"),
            content: Content::Generated(Zeroizing::new(b"rendered".to_vec())),
            observed: file("edit"),
            decision: edited,
        });
        plan.replace_identical();
        let d = deploy_of(&mut plan);
        assert_eq!(d.decision, Update);
        assert_eq!(d.cache.as_ref().unwrap().decision, edited);
    }
}
