//! Read-only inspection from the same plan that `apply` executes:
//! `diff` (may print secrets by design), `status` and `check` (never print
//! content).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::config::{CONFIG_FILE, Metadata};
use crate::diff;
use crate::error::{IoContext, Result};
use crate::execute::{Action, ItemReport, deploy_conflict};
use crate::fsops::{self, FileMeta, Observed};
use crate::hash::Hash;
use crate::paths::RelPath;
use crate::plan::{self, CacheWrite, Conflict, Content, Decision, Deploy, Desired, Plan, PlanItem, Step, resolve_id};
use crate::repo::Context;
use crate::report::{self, Printer, Tone, shown};
use crate::source::{
    Discovery, Mode, Selector, SkipKind, Skipped, Source, check_collisions, not_a_source, shown_label,
};
use crate::state::{Record, State};
use crate::template;

/// The largest file that `diff` shows; a larger one gets a line with the sizes.
const DIFF_MAX: u64 = 1 << 20;

/// One differing item, as `diff` shows it.
struct Shown<'a> {
    item: &'a PlanItem,
    /// The status word in lowercase (`missing`, `outdated`, `modified`,
    /// `conflict`, `error`, ...), or `metadata` when only metadata differs.
    kind: String,
    detail: Option<String>,
    binary: bool,
    text: String,
}

/// Prints differences, as text or as JSON; exit 0 when none, 1 when some,
/// 4 when desired content could not be computed for an item.
pub fn diff(plan: &Plan, state: &State, printer: &Printer) -> Result<i32> {
    let mut shown = Vec::new();
    for item in &plan.items {
        shown.extend(show(item, state.entries.get(&item.dest), printer)?);
    }
    if printer.json {
        print_json(&shown, &printer.warnings);
    } else {
        for s in &shown {
            match (s.kind.as_str(), s.detail.as_deref(), &s.item.step) {
                ("error", Some(msg), Step::Deploy(_)) => {
                    eprintln!("rustow: {}: {}", printer.path(&s.item.dest), report::shown(msg));
                }
                ("error", Some(msg), _) => eprintln!(
                    "rustow: {}: cannot compute desired content: {}",
                    report::shown(s.item.source.path.as_str()),
                    report::shown(msg)
                ),
                _ => crate::report::out(format_args!("{}", s.text)),
            }
        }
    }
    let failed = shown.iter().any(|s| s.kind == "error");
    Ok(if failed { 4 } else { i32::from(!shown.is_empty()) })
}

/// The name of `dest` in a diff: absolute in JSON, as everywhere in JSON
/// output; else as `Printer::path` shows it.
fn label(printer: &Printer, dest: &Path) -> String {
    match printer.json {
        true => dest.display().to_string(),
        false => printer.path(dest),
    }
}

/// What `diff` shows for one item; `None` when the item does not differ.
fn show<'a>(item: &'a PlanItem, old: Option<&Record>, printer: &Printer) -> Result<Option<Shown<'a>>> {
    let label = label(printer, &item.dest);
    if let Step::Deploy(d) = &item.step
        && matches!(d.observed, Observed::Unreadable { .. } | Observed::Hidden)
    {
        return Ok(show_unreadable(item, d, &label));
    }
    let (text, binary) = step_text(item, &label, old)?;
    let (status, detail) = match &item.step {
        // `diff` only reads: a directory it cannot write does not hide the content.
        Step::Deploy(d) => classify_deploy(d, &item.source.mode, old),
        _ => classify_item(item, old),
    };
    if text.is_empty() && status != "ERROR" {
        return Ok(None);
    }
    Ok(Some(Shown {
        item,
        kind: kind(item, status),
        detail,
        binary,
        text,
    }))
}

/// What `diff` shows for one item, as text; a problem is text too.
pub fn item_diff(item: &PlanItem, old: Option<&Record>, printer: &Printer) -> String {
    match show(item, old, printer) {
        Ok(Some(s)) if !s.text.is_empty() => s.text,
        Ok(Some(s)) => shown(&s.detail.unwrap_or_default()).into_owned(),
        Ok(None) => "no difference".into(),
        Err(e) => shown(&e.to_string()).into_owned(),
    }
}

/// The `kind` of a differing item: `metadata` when only the metadata
/// differs, else its status word in lower case.
fn kind(item: &PlanItem, status: &str) -> String {
    match &item.step {
        Step::Deploy(d) if d.decision == Decision::FixMetadata => "metadata".into(),
        _ => status.to_lowercase(),
    }
}

/// A destination that the user cannot read takes the decision of the plan:
/// nothing when it is up to date, the metadata line when only the metadata
/// differs, else an error of that item only.
fn show_unreadable<'a>(item: &'a PlanItem, d: &Deploy, label: &str) -> Option<Shown<'a>> {
    let why = "cannot read the destination (Permission denied); elevated privileges may be required";
    let (kind, detail, text) = match (&d.decision, &d.observed, &d.desired) {
        (Decision::UpToDate, ..) => return None,
        (Decision::FixMetadata, Observed::Unreadable { mode, uid, gid }, Desired::File { meta, .. }) => {
            ("metadata", None, metadata_line(label, (*mode, *uid, *gid), meta))
        }
        _ => ("error", Some(why.into()), String::new()),
    };
    Some(Shown {
        item,
        kind: kind.into(),
        detail,
        binary: false,
        text,
    })
}

/// Diff text of one item, and whether it is binary. Empty for a failed item.
fn step_text(item: &PlanItem, label: &str, old: Option<&Record>) -> Result<(String, bool)> {
    Ok(match &item.step {
        Step::Failed(_) => (String::new(), false),
        Step::Blocked { conflict, detail } => (format!("{label}: {conflict}: {}\n", shown(detail)), false),
        Step::Unfold { .. } => (
            format!("{label}: folded directory link; would become a real directory\n"),
            false,
        ),
        Step::Deploy(d) => deploy_text(label, d, old)?,
    })
}

/// One JSON object for each differing item, and the warnings. Holds content by design.
fn print_json(shown: &[Shown], warnings: &[serde_json::Value]) {
    let items: Vec<_> = shown
        .iter()
        .map(|s| {
            json!({
                "dest": s.item.dest,
                "source": s.item.source.path.as_str(),
                "mode": s.item.source.mode.label(),
                "kind": s.kind,
                "detail": s.detail,
                "binary": s.binary,
                "diff": s.text,
            })
        })
        .collect();
    outln!("{}", json!({ "items": items, "warnings": warnings }));
}

/// Diff text of a deploy step, and whether it is binary; marks a
/// destination whose source changed too.
fn deploy_text(label: &str, d: &Deploy, old: Option<&Record>) -> Result<(String, bool)> {
    let (text, binary) = describe(label, d)?;
    if both_changed(d, old) {
        return Ok((format!("{label}: conflict: {BOTH_CHANGED}\n{text}"), binary));
    }
    Ok((text, binary))
}

fn describe(label: &str, d: &Deploy) -> Result<(String, bool)> {
    let mut out = String::new();
    let mut binary = false;
    match &d.desired {
        Desired::Symlink(target) => return describe_link(label, d, target),
        Desired::File { meta, hash } => {
            if !matches!(d.observed, Observed::File { .. } | Observed::Missing) {
                out.push_str(&format!(
                    "{label}: {}; would become a regular file\n",
                    what(&d.observed)
                ));
            }
            let (text, bin) = content_diff(label, &d.path, &d.observed, (hash, d.content.as_ref()))?;
            binary |= bin;
            out.push_str(&text);
            if let Observed::File { mode, uid, gid, .. } = d.observed
                && !meta.matches(mode, uid, gid)
            {
                out.push_str(&metadata_line(label, (mode, uid, gid), meta));
            }
        }
    }
    Ok((out, binary))
}

/// `describe` for the link to `target`.
fn describe_link(label: &str, d: &Deploy, target: &Path) -> Result<(String, bool)> {
    let link = format!("would link to {}\n", shown(&target.display().to_string()));
    let line = match &d.observed {
        Observed::File { .. } => return describe_replaced(label, d, target, &link),
        Observed::Symlink(have) if have == target => String::new(),
        other => format!("{label}: {}; {link}", what(other)),
    };
    let Some(cache) = &d.cache else {
        return Ok((line, false));
    };
    let (text, binary) = cache_diff(label, cache)?;
    Ok((line + &text, binary))
}

/// `describe_link` for a file in the way: its diff against the content behind
/// the link. The cache entry shows too only when it is a conflict of its own;
/// a new one has that same content.
fn describe_replaced(label: &str, d: &Deploy, target: &Path, link: &str) -> Result<(String, bool)> {
    let (diff, binary) = replaced_diff(label, d, target)?;
    let same = if diff.is_empty() { " with the same content" } else { "" };
    let text = format!("{label}: {}{same}; {link}{diff}", what(&d.observed));
    match &d.cache {
        Some(cache) if matches!(cache.decision, Decision::Conflict(_)) => {
            let (edit, bin) = cache_diff(&format!("{label} (cache entry)"), cache)?;
            Ok((text + &edit, binary || bin))
        }
        _ => Ok((text, binary)),
    }
}

/// The diff of the file at the destination of `d` against the content behind the link to `target`.
fn replaced_diff(label: &str, d: &Deploy, target: &Path) -> Result<(String, bool)> {
    let diff = |hash, content| content_diff(label, &d.path, &d.observed, (hash, Some(content)));
    if let Some(cache) = &d.cache {
        return diff(&cache.hash, &cache.content);
    }
    let path = fsops::split(&d.path)?.0.join(target);
    let (hash, len) = fsops::hash_file(&path)?;
    diff(&hash, &Content::Source { path, len })
}

fn cache_diff(label: &str, cache: &CacheWrite) -> Result<(String, bool)> {
    content_diff(label, &cache.path, &cache.observed, (&cache.hash, Some(&cache.content)))
}

/// The diff of the current file at `path` (seen as `observed`) against the
/// wanted content, and whether it is binary. It reads content only when
/// the hashes differ, and only up to `DIFF_MAX` bytes on each side.
fn content_diff(
    label: &str,
    path: &Path,
    observed: &Observed,
    (hash, want): (&Hash, Option<&Content>),
) -> Result<(String, bool)> {
    let current = match observed {
        Observed::File { hash: have, .. } if have == hash => return Ok((String::new(), false)),
        Observed::File { .. } => Some(fs::symlink_metadata(path).ctx(|| format!("inspect {}", path.display()))?),
        _ => None,
    };
    let sizes = (
        current.as_ref().map_or(0, fs::Metadata::len),
        want.map_or(0, Content::size),
    );
    if sizes.0.max(sizes.1) > DIFF_MAX {
        let text = format!("{label}: differ ({} → {} bytes); too large to show\n", sizes.0, sizes.1);
        return Ok((text, false));
    }
    let current = current.map(|_| fsops::read_file(path)).transpose()?;
    let desired = want.map(Content::read).transpose()?;
    let (current, desired) = (current.as_deref(), desired.as_deref());
    Ok((diff::render(label, current, desired), diff::is_binary(current, desired)))
}

fn what(observed: &Observed) -> String {
    match observed {
        Observed::Missing => "missing".into(),
        Observed::Symlink(t) => format!("links to {}", shown(&t.display().to_string())),
        Observed::File { .. } => "regular file".into(),
        Observed::Unreadable { .. } => "regular file that you cannot read".into(),
        Observed::Hidden => "in a directory that you cannot search".into(),
        Observed::Dir => "directory".into(),
        Observed::Other => "special file".into(),
    }
}

fn metadata_line(label: &str, (mode, uid, gid): (u32, u32, u32), meta: &FileMeta) -> String {
    format!(
        "{label}: metadata mode {mode:04o} uid {uid} gid {gid} -> {}\n",
        show_wanted(meta)
    )
}

fn show_wanted(meta: &FileMeta) -> String {
    let mut parts = Vec::new();
    if let Some(m) = meta.mode {
        parts.push(format!("mode {m:04o}"));
    }
    if let Some(u) = meta.uid {
        parts.push(format!("uid {u}"));
    }
    if let Some(g) = meta.gid {
        parts.push(format!("gid {g}"));
    }
    parts.join(" ")
}

/// One status line.
pub struct Row {
    pub source: String,
    pub dest: Option<PathBuf>,
    pub mode: String,
    pub status: &'static str,
    pub detail: Option<String>,
}

/// Statuses that do not need attention. IGNORED and SKIPPED rows always show.
const CLEAN: [&str; 5] = ["LINKED", "COPIED", "TEMPLATED", "IGNORED", "SKIPPED"];

/// Status rows for the plan, recorded destinations whose source is gone,
/// skipped sources and (on request) ignored paths. Exit 0 when everything
/// is clean; a skipped source does not change it.
pub fn status(
    ctx: &Context,
    plan: &Plan,
    discovery: &Discovery,
    state: &State,
    args: &[String],
    ignored: bool,
    printer: &Printer,
) -> Result<i32> {
    let mut rows: Vec<Row> = plan.items.iter().map(|i| row(i, state)).collect();
    rows.extend(
        orphans(ctx, discovery, state, args)?
            .into_iter()
            .map(|(dest, record, above)| Row {
                source: record.source.to_string(),
                dest: Some(dest.clone()),
                mode: shown_label(&record.mode, record.backend),
                status: if above.is_some() { "SKIPPED" } else { "ORPHANED" },
                detail: Some(above.map_or_else(|| orphan_detail(ctx, discovery, record), |s| s.reason.clone())),
            }),
    );
    rows.extend(
        plan::unwanted(ctx, discovery, &prefixes(args)?, Selector::All, state)
            .into_iter()
            .map(|(dest, record, rule)| Row {
                source: record.source.to_string(),
                dest: Some(dest.clone()),
                mode: shown_label(&record.mode, record.backend),
                status: "UNWANTED",
                detail: Some(format!("ignored by {rule}; `rustow apply` removes it")),
            }),
    );
    // An inactive template that is already an ORPHANED row gets no second row.
    let orphaned: Vec<String> = rows
        .iter()
        .filter(|r| r.status == "ORPHANED")
        .map(|r| r.source.clone())
        .collect();
    let inactive = ctx
        .inactive(discovery, args)?
        .into_iter()
        .filter(|s| !orphaned.contains(&s.path.to_string()));
    rows.extend(ctx.skipped(discovery, args)?.into_iter().chain(inactive).map(|s| Row {
        source: s.path.to_string(),
        dest: None,
        mode: String::new(),
        status: "SKIPPED",
        detail: Some(s.reason.clone()),
    }));
    if ignored {
        rows.extend(ignored_rows(discovery, args)?);
    }
    let attention = rows.iter().filter(|r| !CLEAN.contains(&r.status)).count();
    if printer.json {
        let items: Vec<_> = rows
            .iter()
            .map(|r| json!({ "source": r.source, "dest": r.dest, "mode": r.mode, "status": r.status, "detail": r.detail }))
            .collect();
        outln!("{}", json!({ "items": items, "warnings": printer.warnings }));
    } else {
        print_rows(&rows, attention, printer);
    }
    Ok(i32::from(attention > 0))
}

/// The IGNORED rows of `status --ignored`: each ignored path at or below a
/// path argument, or an ignored directory above one.
fn ignored_rows(discovery: &Discovery, args: &[String]) -> Result<Vec<Row>> {
    let wanted = prefixes(args)?;
    let selected = |p: &&RelPath| wanted.is_empty() || wanted.iter().any(|a| p.starts_with(a) || a.starts_with(p));
    let row = |p: &RelPath| Row {
        source: p.to_string(),
        dest: None,
        mode: String::new(),
        status: "IGNORED",
        detail: None,
    };
    Ok(discovery.ignored.iter().filter(selected).map(row).collect())
}

/// The status rows as text, then the summary line.
fn print_rows(rows: &[Row], attention: usize, printer: &Printer) {
    for r in rows
        .iter()
        .filter(|r| printer.verbose || !CLEAN.contains(&r.status) || matches!(r.status, "IGNORED" | "SKIPPED"))
    {
        outln!("{}", row_line(r, printer));
    }
    if !printer.quiet {
        outln!("{}", summary(rows, attention));
    }
}

/// One status row as text.
fn row_line(r: &Row, printer: &Printer) -> String {
    let dest = r
        .dest
        .as_deref()
        .map(|d| format!("{}  <- ", printer.path(d)))
        .unwrap_or_default();
    let mode = if r.mode.is_empty() {
        String::new()
    } else {
        format!(" ({})", r.mode)
    };
    let detail = report::detail(r.detail.as_deref());
    let status = printer.paint(&format!("{:>9}", r.status), tone(r.status));
    format!("{status} {dest}{}{mode}{detail}", shown(&r.source))
}

/// The tone of a status word: the tone of what `apply` does with the item,
/// except MISSING, which needs attention.
fn tone(status: &str) -> Tone {
    match status {
        "OUTDATED" | "UNWANTED" => Tone::Change,
        "UNMANAGED" | "ORPHANED" => Tone::Note,
        "ERROR" => Tone::Error,
        "LINKED" | "COPIED" | "TEMPLATED" | "IGNORED" => Tone::Quiet,
        // MISSING, MODIFIED, CONFLICT, SKIPPED; a new word needs attention until it gets an arm.
        _ => Tone::Warn,
    }
}

/// "N ok, N need attention"; skipped sources and ignored paths are counted
/// apart, when any.
fn summary(rows: &[Row], attention: usize) -> String {
    let count = |status| rows.iter().filter(|r| r.status == status).count();
    let (skipped, ignored) = (count("SKIPPED"), count("IGNORED"));
    let mut parts = vec![format!("{} ok", rows.len() - attention - skipped - ignored)];
    for (n, what) in [(skipped, "skipped"), (ignored, "ignored")] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    parts.push(format!("{attention} need attention"));
    parts.join(", ")
}

fn row(item: &PlanItem, state: &State) -> Row {
    let (status, detail) = classify_item(item, state.entries.get(&item.dest));
    Row {
        source: item.source.path.to_string(),
        dest: Some(item.dest.clone()),
        mode: item.source.mode.shown_label(),
        status,
        detail,
    }
}

fn classify_item(item: &PlanItem, old: Option<&Record>) -> (&'static str, Option<String>) {
    match &item.step {
        Step::Failed(msg) => ("ERROR", Some(msg.clone())),
        Step::Deploy(d) if d.unwritable.is_some() => ("ERROR", d.unwritable.clone()),
        Step::Blocked { conflict, detail } => ("CONFLICT", Some(format!("{conflict}: {detail}"))),
        Step::Unfold { .. } => ("OUTDATED", Some("folded directory will be unfolded".into())),
        Step::Deploy(d) => classify_deploy(d, &item.source.mode, old),
    }
}

const BOTH_CHANGED: &str = "source and destination both changed since rustow last applied it";

/// A modified destination (or cache entry) whose desired content changed too
/// since the last apply (spec §8.5). `old` is the record of that apply.
fn both_changed(d: &Deploy, old: Option<&Record>) -> bool {
    let modified = Decision::Conflict(Conflict::Modified);
    (d.decision == modified || d.cache.as_ref().is_some_and(|c| c.decision == modified))
        && old.is_some_and(|r| r.applied_hash != d.record.applied_hash)
}

/// Status of a deploy step from its destination and cache decisions.
fn classify_deploy(d: &Deploy, mode: &Mode, old: Option<&Record>) -> (&'static str, Option<String>) {
    let cache = d.cache.as_ref().map(|c| c.decision);
    match (d.decision, cache) {
        _ if both_changed(d, old) => ("CONFLICT", Some(BOTH_CHANGED.into())),
        (Decision::Conflict(Conflict::Modified), _) | (_, Some(Decision::Conflict(Conflict::Modified))) => {
            ("MODIFIED", None)
        }
        // The detail of `apply`, for example "(broken symlink to gone)".
        (Decision::Conflict(_), _) | (_, Some(Decision::Conflict(_))) => {
            ("CONFLICT", deploy_conflict(d).map(|(_, detail)| detail))
        }
        (Decision::Create, _) => ("MISSING", None),
        (Decision::Update | Decision::FixMetadata, _) | (_, Some(Decision::Create | Decision::Update)) => {
            ("OUTDATED", None)
        }
        (Decision::Adopt, _) => (
            "UNMANAGED",
            Some("already correct but not recorded; apply adopts it".into()),
        ),
        // The detail of a destination that the plan compared with the state.
        _ => (deployed_status(mode), d.detail.clone()),
    }
}

/// Status of an up-to-date destination, by mode.
fn deployed_status(mode: &Mode) -> &'static str {
    match mode {
        Mode::Link | Mode::DecryptLink(_) => "LINKED",
        Mode::FileCopy(_) | Mode::DecryptCopy(..) => "COPIED",
        Mode::TemplateLink(_) | Mode::TemplateCopy(..) => "TEMPLATED",
    }
}

/// The recorded source is still in the repository: one of `known` (the
/// sources and skipped files) or a folded directory.
fn source_exists(ctx: &Context, known: &HashSet<&RelPath>, record: &Record) -> bool {
    known.contains(&record.source) || (record.folded_dir && ctx.root.join(record.source.as_path()).is_dir())
}

/// A recorded destination whose source is not a source now, and the
/// skipped path above that source, if any.
type Gone<'a, 'd> = (&'a PathBuf, &'a Record, Option<&'d Skipped>);

/// The path arguments as repository paths; none (or ".") selects all.
fn prefixes(args: &[String]) -> Result<Vec<RelPath>> {
    (args.iter())
        .filter(|a| !matches!(a.as_str(), "." | "./"))
        .map(|a| RelPath::parse(a))
        .collect()
}

/// Recorded destinations in the current targets whose source no longer
/// exists or deploys to another destination now. A source that a matching
/// `[[global_rules]]` entry ignores is UNWANTED instead (`plan::unwanted`).
/// A source below a skipped path (an unreadable directory) comes with that
/// path: rustow cannot tell if it is still there.
fn orphans<'a, 'd>(
    ctx: &Context,
    discovery: &'d Discovery,
    state: &'a State,
    args: &[String],
) -> Result<Vec<Gone<'a, 'd>>> {
    let prefixes = prefixes(args)?;
    let present: Vec<&Skipped> = discovery
        .skipped
        .iter()
        .filter(|s| s.kind == SkipKind::Present)
        .collect();
    let paths: HashSet<&RelPath> = (discovery.sources.iter().map(|s| &s.path))
        .chain(present.iter().map(|s| &s.path))
        .collect();
    let dests: HashMap<&RelPath, PathBuf> = (discovery.sources.iter())
        .map(|s| (&s.path, ctx.dest_path(s)))
        .collect();
    let mut found = Vec::new();
    for (dest, record) in &state.entries {
        let moved = dests.get(&record.source).is_some_and(|now| now != dest);
        let known = source_exists(ctx, &paths, record) && !moved;
        let not_for_host = plan::unwanted_by(ctx, record).is_some();
        let selected = prefixes.is_empty() || prefixes.iter().any(|p| record.source.starts_with(p));
        if known || not_for_host || !selected || !dest.starts_with(ctx.target_root(record.scope)) {
            continue;
        }
        let above = present.iter().find(|s| record.source.strip_prefix(&s.path).is_some());
        found.push((dest, record, above.copied()));
    }
    Ok(found)
}

/// Names the command that removes one orphaned destination (`undeploy`
/// with no path would remove every managed destination).
/// A template whose meta condition turned false names that condition; a
/// path that is there but is not a source says why. A source that deploys
/// to another destination now names `undeploy orphaned`, which keeps the
/// new one.
fn orphan_detail(ctx: &Context, discovery: &Discovery, record: &Record) -> String {
    if discovery.sources.iter().any(|s| s.path == record.source) {
        return format!(
            "the source deploys to another destination now; `rustow undeploy orphaned {}` removes it",
            record.source
        );
    }
    let why = match discovery.inactive.iter().find(|s| s.path == record.source) {
        Some(s) => s.reason.clone(),
        None => not_a_source(&ctx.root, &ctx.ignore, &record.source)
            .map_or_else(|| "source removed".into(), |why| format!("source {why}")),
    };
    format!("{why}; `rustow undeploy {}` removes it", record.source)
}

/// The destinations of the ORPHANED rows of `status` for `args`.
pub fn orphaned(ctx: &Context, discovery: &Discovery, state: &State, args: &[String]) -> Result<HashSet<PathBuf>> {
    let found = orphans(ctx, discovery, state, args)?;
    Ok(found
        .into_iter()
        .filter(|(_, _, above)| above.is_none())
        .map(|(dest, _, _)| dest.clone())
        .collect())
}

/// Report lines for the orphaned destinations a deploy command covers.
/// Nothing is removed and the exit code does not change.
pub fn orphan_reports(
    ctx: &Context,
    discovery: &Discovery,
    state: &State,
    args: &[String],
    selector: Selector,
) -> Result<Vec<ItemReport>> {
    let found = orphans(ctx, discovery, state, args)?;
    Ok(found
        .into_iter()
        .filter(|(_, record, above)| above.is_none() && selector.includes_label(&record.mode))
        .map(|(dest, record, _)| ItemReport {
            source: record.source.clone(),
            dest: dest.clone(),
            mode: shown_label(&record.mode, record.backend),
            action: Action::Orphaned,
            detail: Some(orphan_detail(ctx, discovery, record)),
        })
        .collect())
}

/// Offline validation: discovery (configuration, ignore rules,
/// registrations), destination collisions, owner and group names and
/// plaintext template rendering. Never decrypts. Exit 0 clean, 1 findings.
/// Skipped sources are warnings, not findings, except a template whose
/// meta block is wrong: `apply` would quietly stop managing it.
pub fn check(ctx: &Context, printer: &mut Printer) -> Result<i32> {
    let discovery = ctx.discover()?;
    let (meta_problems, skipped): (Vec<&Skipped>, Vec<&Skipped>) =
        discovery.skipped.iter().partition(|s| s.is_meta_problem());
    printer.warn(skipped);
    printer.warn(&discovery.rule_warnings);
    let mut findings: Vec<String> = check_collisions(&discovery.sources, crate::plan::case_folding(ctx))
        .iter()
        .map(ToString::to_string)
        .collect();
    findings.extend(meta_problems.iter().map(|s| format!("{}: {}", s.path, s.reason)));
    findings.extend(unknown_ids(ctx, &discovery.sources));
    let untrusted = crate::plan::Conflict::UntrustedSource;
    findings.extend(
        discovery
            .sources
            .iter()
            .filter_map(|s| crate::plan::untrusted_source(ctx, s).map(|why| format!("{}: {untrusted}: {why}", s.path))),
    );
    findings.extend(render_problems(ctx, &discovery.sources)?);
    if printer.json {
        outln!(
            "{}",
            json!({ "sources": discovery.sources.len(), "problems": findings, "warnings": printer.warnings })
        );
    } else {
        for f in &findings {
            outln!("problem: {}", shown(f));
        }
        if !printer.quiet {
            outln!(
                "{} checked, {}",
                report::plural(discovery.sources.len(), "source"),
                report::plural(findings.len(), "problem")
            );
        }
    }
    Ok(i32::from(!findings.is_empty()))
}

/// Why each plaintext template fails as `apply` would render it: not
/// text, or a render error.
fn render_problems(ctx: &Context, sources: &[Source]) -> Result<Vec<String>> {
    let context = template::context(&ctx.config.vars, &ctx.host, &ctx.home_target);
    let mut out = Vec::new();
    for s in sources
        .iter()
        .filter(|s| matches!(s.mode, Mode::TemplateLink(None) | Mode::TemplateCopy(None, _)))
    {
        let bytes = fsops::read_file(&ctx.root.join(s.path.as_path()))?;
        let name = s.path.as_str();
        if let Err(e) = template::text(name, &bytes).and_then(|text| template::render_plain(name, text, &context)) {
            out.push(e);
        }
    }
    Ok(out)
}

/// Each owner or group that this system does not know: of a `[[files]]`
/// or `[[template_rules]]` entry, or of the meta block of a plaintext
/// template copy without a rule (its settings come from the block).
fn unknown_ids(ctx: &Context, sources: &[Source]) -> Vec<String> {
    let mut out = Vec::new();
    for (table, entries) in [
        ("files", &ctx.config.files),
        ("template_rules", &ctx.config.template_rules),
    ] {
        for (path, meta) in entries {
            out.extend(unknown_names(meta).map(|why| format!("{CONFIG_FILE}: [[{table}]] source '{path}': {why}")));
        }
    }
    for s in sources.iter().filter(|s| ctx.config.template_meta(&s.path).is_none()) {
        if let Mode::TemplateCopy(None, meta) = &s.mode {
            out.extend(unknown_names(meta).map(|why| format!("{}: template meta block: {why}", s.path)));
        }
    }
    out
}

/// Why each owner or group name of `meta` is unknown on this system.
fn unknown_names(meta: &Metadata) -> impl Iterator<Item = String> + '_ {
    [(&meta.owner, false), (&meta.group, true)]
        .into_iter()
        .filter_map(|(id, group)| resolve_id(id.as_ref()?, group).err())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &'static str) -> Row {
        Row {
            source: ".x".into(),
            dest: Some("/t/.x".into()),
            mode: "link".into(),
            status,
            detail: None,
        }
    }

    /// On a terminal a status word takes the color of what `apply` does
    /// with the item: green for a change, cyan for a note, yellow for a
    /// conflict or a skip, red for an error, dim when nothing is to do.
    /// MISSING is yellow: a destination that is not there needs attention.
    #[test]
    fn status_words_are_colored_on_a_terminal() {
        let p = Printer::colored(true);
        for (status, code) in [
            ("MISSING", "33"),
            ("OUTDATED", "32"),
            ("UNWANTED", "32"),
            ("UNMANAGED", "36"),
            ("ORPHANED", "36"),
            ("MODIFIED", "33"),
            ("CONFLICT", "33"),
            ("SKIPPED", "33"),
            ("ERROR", "31"),
            ("LINKED", "2"),
            ("COPIED", "2"),
            ("TEMPLATED", "2"),
            ("IGNORED", "2"),
        ] {
            let want = format!("\x1b[{code}m{status:>9}\x1b[0m /t/.x  <- .x (link)");
            assert_eq!(row_line(&row(status), &p), want, "{status}");
        }
        let plain = row_line(&row("MISSING"), &Printer::colored(false));
        assert_eq!(plain, "  MISSING /t/.x  <- .x (link)");
    }
}
