# Command reference

Run `rustow --help` and `rustow <command> --help` for the full text.

```
rustow [OPTIONS] [COMMAND]
```

Without a command, rustow runs `apply`.

## Everyday commands

| I want to…                                | Run                                       |
| ----------------------------------------- | ----------------------------------------- |
| Set up a repository                       | `rustow init`                             |
| Put an existing file under rustow         | `rustow import ~/.bashrc`                 |
| See what would change                     | `rustow apply --dry-run`                  |
| Deploy everything                         | `rustow apply`                            |
| Deploy, and keep my old files as backups  | `rustow apply --backup`                   |
| See what is out of place                  | `rustow status`                           |
| See the content differences               | `rustow diff`                             |
| Check the repository without deploying    | `rustow check`                            |
| Check the environment (keys, directories) | `rustow doctor`                           |
| Encrypt or edit a secret                  | `rustow enc PATH`, `rustow enc edit PATH` |
| Deploy one file as a copy                 | `rustow file add PATH`                    |
| Remove what rustow deployed               | `rustow undeploy`                         |

The sections below describe every option and command.

## Global options

| Option                      | Meaning                                                                                                                                                                                                                                                                                                 |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `-r`, `--repo <DIR>`        | Repository root. Default: `$RUSTOW_REPO`, else the nearest ancestor with `rustow.toml` or `.rustowignore`. Only `init` falls back to the current directory; other commands stop with exit 2.                                                                                                            |
| `-t`, `--target <DIR>`      | Target of home sources. A symlink in the path must pass the [trust rule](security.md#trust-rule) for symlinked ancestors. Otherwise, or when the directory is missing, rustow stops with exit 2.                                                                                                        |
| `-R`, `--root-target <DIR>` | Target of `rustowroot/` sources. The same check as for `--target` applies.                                                                                                                                                                                                                              |
| `-n`, `--dry-run`           | Show what would change. Change nothing.                                                                                                                                                                                                                                                                 |
| `-v`, `--verbose`           | Also list unchanged items.                                                                                                                                                                                                                                                                              |
| `-q`, `--quiet`             | Print only conflicts and errors.                                                                                                                                                                                                                                                                        |
| `-j`, `--json`              | JSON output. Paths of destinations are absolute; text output shortens the home directory to `~`.                                                                                                                                                                                                        |
| `--no-color`                | No colors. Also `NO_COLOR` with a value that is not empty.                                                                                                                                                                                                                                              |
| `-i`, `--interactive`       | Allow passphrase prompts: GnuPG pinentry and the age identity prompt. This is on when standard input is a terminal. Without a terminal and without the flag, a locked key fails (exit 4) with a hint. This also applies to `enc edit`. See [encryption](encryption.md#interactive-and-unattended-runs). |
| `-h`, `--help`              | Help.                                                                                                                                                                                                                                                                                                   |
| `-V`, `--version`           | Version.                                                                                                                                                                                                                                                                                                |

A global option can go before or after the command. Each command takes only the global options that it reads. The help and the completion of a command show only those. Another global option exits 2: "`rustow status` does not take --dry-run".

| Options                      | Commands                                                                                                                                                                                                                                                  |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `-r`, `-t`, `-R`, `-j`, `-q` | Every command except `completions`.                                                                                                                                                                                                                       |
| `-n`                         | Commands that change files: bare `rustow`, `apply`, `link`, `unlink`, `undeploy`, `file apply`, `template apply`, `init`, `import`, `file add`, `file remove`, `cache clean`, `state import`, `state adopt`.                                              |
| `-v`                         | Commands that list items: bare `rustow`, `apply`, `link`, `unlink`, `undeploy`, `file apply`, `template apply`, `init`, `import`, `status`.                                                                                                               |
| `--no-color`                 | Commands that print status words: bare `rustow`, `apply`, `link`, `unlink`, `undeploy`, `file apply`, `template apply`, `status`, `init`, `import`, `file add`, `file remove`, `cache clean`, `state import`, `state adopt`, `enc`, `enc edit`, `doctor`. |
| `-i`                         | Commands that decrypt or encrypt: bare `rustow`, `apply`, `file apply`, `template apply`, `diff`, `file diff`, `status`, `enc`, `enc edit`.                                                                                                               |

A relative path in `--repo`, `RUSTOW_REPO`, `--target` or `--root-target` starts at the working directory. rustow needs the working directory only for such a path and to find the repository. When the working directory was deleted, an absolute path still works. Else rustow stops with exit 4: "current directory: No such file or directory".

## Conflict options

`apply`, `link`, `file apply`, `template apply` and bare `rustow` take these options. Put them after the command: `rustow apply --backup`. Before a command, they exit 2. Other commands do not take them.

| Option                         | Meaning                                                                                                                         |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| `-b`, `--backup`               | Same as `--on-conflict backup`.                                                                                                 |
| `-f`, `--force`                | Same as `--on-conflict overwrite`.                                                                                              |
| `-c`, `--on-conflict <POLICY>` | `ask`, `skip`, `abort`, `backup` or `overwrite`. Default: [`defaults.on_conflict`](configuration.md#defaults), normally `skip`. |

`unlink` and `undeploy` take only `--on-conflict skip` and `--on-conflict abort`. `state export` takes `-f` (`--force`) to replace FILE.

### Ask about each conflict

`--on-conflict ask` asks about each conflict that `--backup` or `--force` can resolve:

```text
conflict 1 of 3: ~/.bashrc  <- .bashrc (link): existing destination is not managed by rustow
[s]kip, [b]ackup, [o]verwrite, [d]iff, [q]uit? (S, B, O: also for all others) [s]
```

| Answer        | Effect                                                                                                                                                  |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `s` or Enter  | Leave this destination.                                                                                                                                 |
| `b`           | Move it to the backup directory, then deploy.                                                                                                           |
| `o`           | Replace it.                                                                                                                                             |
| `S`, `B`, `O` | The same answer for this conflict and all that follow.                                                                                                  |
| `d`           | Show what `rustow diff` shows for it, then ask again. For a link over a normal file, this is one line without the content. It can show private content. |
| `q` or Ctrl-D | Stop. Nothing changed. Exit 3. An answer counts only after Enter.                                                                                       |
| Ctrl-C        | Stop. Nothing changed. Exit 130.                                                                                                                        |

When the cache entry behind a link was edited too, the question names it, and the answer holds for both. All questions come before the first change. Other conflicts, for example a directory in the way, get no question, and rustow reports them. The same holds for a system file that you cannot read, when only root can find its change. If a file changes after its question, that item fails and the file stays.

The questions need a terminal on standard input and text output. Without them (or with `--json`), `--on-conflict ask` exits 2 before any change, and `on_conflict = "ask"` in [`[defaults]`](configuration.md#defaults) acts as `skip`. A dry run asks nothing. `import` never asks.

## Commands

| Command                                       | Purpose                                                                                                                                            |
| --------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| `apply [PATH]...`                             | Deploy all eligible sources. In [copy mode](configuration.md#copy-mode), it makes no new symlink, except for a template with `meta.type = "link"`. |
| `link [PATH]...`                              | Deploy ordinary plaintext symlinks only. System files are never symlinks. In copy mode, only a path argument makes a new link.                     |
| `unlink [PATH]...`                            | Remove managed link-mode symlinks (and folded directory links), and their copy-mode registrations.                                                 |
| `init`                                        | Prepare the repository. Deploys nothing.                                                                                                           |
| `import [--link\|--copy\|--template] PATH...` | Put existing files into the repository and deploy them back. PATH is a normal file path. See [import](#import).                                    |
| `file add\|remove [PATH]...`                  | Register copy sources in the state, or unregister them from the state and `[[files]]`.                                                             |
| `file list`                                   | List registered sources.                                                                                                                           |
| `file apply`                                  | Deploy registered copies only.                                                                                                                     |
| `file diff`                                   | Diff registered copies.                                                                                                                            |
| `template list`                               | List templates and how they deploy.                                                                                                                |
| `template apply`                              | Deploy templates only (also encrypted).                                                                                                            |
| `diff [PATH]...`                              | Show differences. May print secrets.                                                                                                               |
| `status [--ignored] [PATH]...`                | Show the state of each destination.                                                                                                                |
| `check`                                       | Validate offline.                                                                                                                                  |
| `doctor`                                      | Report on the environment.                                                                                                                         |
| `undeploy [-y] [PATH]...`                     | Remove managed destinations of any mode. Without a path, asks first.                                                                               |
| `undeploy orphaned [PATH]...`                 | Remove only the ORPHANED destinations. Does not ask. A source named `orphaned` is `./orphaned`.                                                    |
| `cache clean`                                 | Remove unused cache entries and stale edit workspaces.                                                                                             |
| `state export [FILE]`                         | Print (or write) the `file add` and copy-mode `link` registrations as JSON. `-` prints them.                                                       |
| `state import FILE`                           | Add the registrations in FILE (`-` for stdin) to this machine.                                                                                     |
| `state adopt OLD_ROOT`                        | Take over the state of this repository from its path before a move.                                                                                |
| `enc [--backend age\|gpg] PATH`               | Encrypt a source.                                                                                                                                  |
| `enc edit [--reencrypt] PATH`                 | Edit an encrypted source.                                                                                                                          |
| `completions <SHELL>`                         | Print a completion script (`bash`, `zsh`, `fish`, `elvish`, `powershell`). See [shell completions](installation.md#shell-completions).             |

Path arguments are repository-relative. They are never relative to the current directory. The one exception is [`import`](#import), whose paths name files outside the repository. A path argument that matches only sources of other modes is a usage error (exit 2). A path argument that names a [skipped source](#skipped-sources) is a usage error (exit 2) with the reason, for example "source 'rustowroot/etc/x': system files deploy only as copies; register it with `rustow file add rustowroot/etc/x`". A directory argument that holds skipped sources deploys the other sources and prints a warning for each skipped one.

## Exit codes

| Code | Meaning                                                                                                                                                                            |
| ---- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0    | Success, or clean.                                                                                                                                                                 |
| 1    | Differences found (`diff`, `status`, `check`). `doctor` uses 1 for a failed check.                                                                                                 |
| 2    | Usage or configuration error. A problem with one source is a warning, not exit 2.                                                                                                  |
| 3    | Conflicts. The default policy deployed the other items. Under `--on-conflict abort`, or after `q` at a question, nothing changed.                                                  |
| 4    | Runtime or partial failure. This includes render failure, decrypt failure, a destination directory that you cannot write, a state file that rustow cannot write, and interruption. |
| 130  | A second SIGINT, SIGTERM or SIGHUP while rustow changes files. rustow exits at once. Also the first one at a question.                                                             |
| 141  | The reader of the output closed the pipe, for example `rustow status \| head`.                                                                                                     |

rustow catches SIGINT, SIGTERM and SIGHUP only while it changes files: in `apply`, `link`, `file apply`, `template apply`, `import`, `unlink` and `undeploy` after the plan, and in `enc edit`. The first signal stops the run between items (exit 4). A second signal exits at once with 130. At any other time, for example while rustow plans or in a command that only reads, a signal ends rustow with the default action of the signal. The shell then shows 128 plus the number of the signal: 130 for SIGINT, 129 for SIGHUP and 143 for SIGTERM.

## import

`rustow import PATH...` puts existing files into the repository and deploys them back to their place. It works from any directory: the repository comes from `--repo`, `RUSTOW_REPO` or the current directory, as for every command.

```sh
export RUSTOW_REPO=~/dotfiles
cd ~/.config/nvim
rustow import init.lua                  # ~/.config/nvim/init.lua -> .config/nvim/init.lua
rustow import --template ~/.gitconfig   # -> .gitconfig.tmpl
rustow import /etc/example/app.conf     # -> rustowroot/etc/example/app.conf
```

PATH is a normal file path: absolute, or relative to the current directory. rustow makes the same path in the repository, below `rustowroot/` for a file outside the home target. It takes files only. For a directory, let the shell list the files: `rustow import ~/.config/app/*`.

| Option       | In the repository | The original in `~`              | The original outside `~` |
| ------------ | ----------------- | -------------------------------- | ------------------------ |
| (none)       | `x`               | a link, or as `defaults.mode`    | stays, as a copy         |
| `--link`     | `x`               | replaced by a link               | exit 2                   |
| `--copy`     | `x`               | stays, as a copy                 | stays, as a copy         |
| `--template` | `x.tmpl`          | replaced by a link to the render | stays, as a copy         |

- Without an option, `mode = "copy"` in `[defaults]` makes `import` copy. An explicit `--link` then registers the link, as `rustow link PATH` does.
- `--copy` registers the file on this machine, as `rustow file add` does. A note prints the `[[files]]` entry that the other machines need.
- `--template` accepts only a file that renders to exactly the same bytes. A file that contains `{{`, `{%` or `{#` is refused: import it without `--template`, rename it and edit it. When the deployed file would lose its mode (an executable file, or a copy whose mode is not 0644), rustow adds a `meta.mode` line at the top, and the original stays as a copy. A `[[template_rules]]` entry with metadata has priority: then rustow adds no line.
- The copy in the repository keeps the mode of the original, without write access for the group and others.
- For a file whose mode gives others no read access, a note reminds you that the repository now holds it as plaintext. Run `rustow enc` before you commit it.

rustow checks every path first. When one check fails, it writes nothing:

| Exit | Cause                                                                                                                      |
| ---- | -------------------------------------------------------------------------------------------------------------------------- |
| 2    | The path is missing, a symlink, a directory, a special file or a file that you cannot read.                                |
| 2    | It is in the repository, the cache or the state directory, or it is below neither target.                                  |
| 2    | It is ignored or reserved, or its name is not valid UTF-8.                                                                 |
| 2    | It would not deploy back to its place: a name that ends in `.age`, `.gpg` or `.tmpl`, or a `destination` in `rustow.toml`. |
| 2    | It is registered as a copy and you ask for a link, or it is a link already and you ask for another mode.                   |
| 2    | A directory above it is a symlink or a file in the repository.                                                             |
| 2    | It belongs to another user (root may own a system file), or it has a setuid, setgid or sticky bit.                         |
| 3    | The repository has another file at that path, or another source deploys to the same place.                                 |

Then rustow writes the repository copies and deploys these sources as `apply` does. It replaces an original only while its content is the content that rustow deploys, and it does so in one step. When this fails, the original stays, the repository copy stays too, and the exit code is 3 or 4. Run the same command again to finish. This also works after a run that was killed. A file that is imported already is unchanged. `import` does not change how such a file deploys: an option that asks for another mode gives exit 2.

`import` never edits `rustow.toml`, never runs Git, and never uses sudo to read a file. A dry run makes the checks and shows each file, but it cannot see a problem that only the deployment finds, for example a directory that you cannot write.

When a directory such as `~/.config` is a symlink to a place outside `~`, name the file through `~`: `rustow import ~/.config/app/x`. In a shell whose current directory is the real place, a relative path names a file outside `~`, and rustow treats it as a system file.

## Skipped sources

A problem with one source does not stop the run. rustow skips that source and deploys the other sources. You can leave a file undeployed on purpose. rustow skips:

- an ordinary or encrypted system file that is not in `[[files]]`;
- a name with nested encryption suffixes, such as `x.age.gpg`;
- a name that is empty after rustow removes the suffixes, such as `.age`;
- a file with a `[[template_rules]]` entry that is not a template;
- a template in `[[files]]`;
- a symlink or another file that is not a regular file;
- a file or directory whose name is not valid UTF-8 ("name is not valid UTF-8; rename it"). The warning shows each bad byte sequence as `�`. rustow skips everything below such a directory, and a directory above it does not fold. A `.rustowignore` pattern that matches the name (with `�`) ignores it without a warning;
- a directory or a path below the repository root that rustow cannot read, for example a directory without read permission or a path that is too long ("cannot read: Permission denied …"). A directory above it does not fold. A repository root that rustow cannot read still stops the command;
- a `[[files]]` or `[[template_rules]]` entry, or a `rustow file add` registration, whose source does not exist, is ignored, is reserved or is a directory.

`apply`, `rustow` without a command, `link`, `file apply`, `template apply` and `diff` print one line on stderr for each skipped source in the path selection:

```text
warning: rustowroot/etc/x: system files deploy only as copies; register it with `rustow file add rustowroot/etc/x`
warning: n.age.gpg: nested encryption suffixes are not supported
warning: .vimrc: is a symbolic link; rustow deploys regular files only. Add it to .rustowignore to skip it
warning: gone.json: rustow.toml [[files]] entry does not exist (remove the entry, e.g. with `rustow file remove`)
```

`-q` hides these lines. With `--json`, the output has a `warnings` array. Each object has `source` and `reason`. Warnings do not change the exit code. `status` shows a skipped source as SKIPPED. `check` prints the warnings, but they are not problems. `unlink` and `undeploy` read only the state, so they do not look at skipped sources.

Problems that are not about one source still stop every command with exit 2. Examples: a `rustow.toml`, `rustow.local.toml` or `.rustowignore` that rustow cannot read (the message names the file and the cause, for example "Permission denied"), TOML syntax, an unknown key, an unsupported `version`, a bad `mode` string, a path to the repository root that is not UTF-8, a cache or state directory that is the repository or one of its parents, or an in-repository cache or state directory that holds files that are not rustow's. Some problems with these directories have other exit codes: a state directory that you do not own, or that is not a real directory (also a symlink to a directory), exits 4. A symlink above the state directory is followed only when it passes the trust rule. A symlink or a non-directory above an in-repository cache or state directory exits 3. See [cache and state directories](configuration.md#cache-and-state-directories).

## Conflict policies

- `skip` (default): leave conflicting destinations. Deploy the rest. An item that fails to plan (for example a render error) does not stop the other items. Exit 3, or 4 for an error.
- `abort`: if any item conflicts or fails to plan, rustow writes nothing. The summary then starts with "conflicts found", "errors found" or "conflicts and errors found", then ", nothing written: …".
- `backup`: move the old object to `<state_dir>/backups/<repo-id>/<UTC YYYYmmddTHHMMSSZ>-<pid>/<home|root|cache>/<dest-rel>`. The directories are private. rustow makes them as you before it changes the item, also for a system file that the sudo helper replaces. It makes them only for an item whose change can move an object away: a conflict, or a change of a file that you cannot read or see. Such a file can still hold the recorded content: then nothing moves. When the state directory is on another filesystem, rustow copies the object into a temporary file there, renames it to the backup name, and then removes the original. When the copy fails (for example, the disk is full), no partial backup stays, the original stays in place, and the item fails. At the end of the run, rustow removes each backup directory of the run that stays empty.
- `overwrite`: replace the file or symlink.

`backup` and `overwrite` never replace a directory or a special file. They never act through an unsafe ancestor symlink. They never touch a destination that resolves inside the repository, the cache or the state directory: such an item is a conflict.

## Decisions

| Destination                                                                                              | Action                                                                                                          |
| -------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| Missing                                                                                                  | create                                                                                                          |
| Own recorded symlink with old target                                                                     | update                                                                                                          |
| Correct but not recorded                                                                                 | adopt (record it; no write). `status` shows UNMANAGED.                                                          |
| Symlink in other text that reaches the same source (for example an absolute path)                        | update (rewrite it as rustow's link text)                                                                       |
| Foreign file or symlink, not recorded (also a broken symlink)                                            | conflict                                                                                                        |
| Managed copy unchanged, desired content changed                                                          | update                                                                                                          |
| Destination changed since last apply                                                                     | MODIFIED conflict                                                                                               |
| Cache entry behind rustow's link changed since last apply (also after a switch to a copy)                | conflict on the cache entry; `--backup` saves it under `backups/…/cache/<dest>`                                 |
| Several sources map to the destination                                                                   | conflict (collision)                                                                                            |
| Symlink target fails the [trust rule](security.md#trust-rule) (home files only; system files are copies) | conflict ("untrusted link target")                                                                              |
| Directory of the destination is not writable                                                             | error, also in `--dry-run` and `status`; `diff` still shows the content                                         |
| File that you cannot read, recorded copy                                                                 | compared with the state; see [system files](system-files.md#destinations-that-you-cannot-read)                  |
| File that you cannot read, not recorded                                                                  | conflict ("cannot read the destination; rustow has no record of it")                                            |
| Destination in a directory that you cannot search                                                        | compared with the state; see [system files](system-files.md#destinations-in-a-directory-that-you-cannot-search) |

Two sources collide when they have the same destination, for example `x`, `x.age` and `x.tmpl`. On a case-insensitive target filesystem, names that differ only in case collide too. A root target of `/` always counts as case-sensitive (known limit).

A home destination in a directory that you cannot write is an error already in the plan: "cannot write to directory X: Permission denied …; elevated privileges may be required". So the dry run, `status` (ERROR) and the real run show it. `apply` exits with 4, also with `--dry-run`. Under the default policy, rustow writes the other items and reports this item as an error. With `--on-conflict abort`, rustow writes nothing. `diff` only reads, so it still shows the desired content of such an item. A system file that you cannot write goes through sudo instead ("via sudo"). See [system files](system-files.md#privileges).

Before it replaces an object, rustow checks the object again. If it changed, the item fails. A change of only the mode or the owner checks the file that it opened and changes that same file, so a file that takes the name in the meantime is never changed. When a user other than root, you and the configured owner owns the file, rustow writes a new file instead: that user could keep the old one open and write it after the change. The new file does not keep the owner, group or mode of the old one, and rustow does not adopt the old one, also when the state records it. It gets the `owner`, `group` and `mode` of the entry, else those of a new file. rustow creates a new destination only if nothing appeared at that path in the meantime. After it writes, rustow verifies. A failed item removes the empty directories that it created, deepest first; the state records only the created directories that stay. There is no global rollback. SIGINT, SIGTERM and SIGHUP stop rustow between items. This holds from the moment rustow takes the lock, also while it still plans: then it changes nothing, each item fails with "interrupted before this item; nothing changed", and rustow exits with 4. A second signal exits at once. Two cases end rustow at once with the exit code of the signal (130 for SIGINT, 143 for SIGTERM, 129 for SIGHUP), and nothing changed: a signal at the question of `undeploy`, and a signal to a command that changes no destination (for example `status`, or `apply` before it takes the lock). A signal at the age passphrase prompt of `--interactive` exits at once with 130, and nothing changed. rustow saves the state file once, at the end of the run. It also saves it when a first signal stops the run. After SIGKILL or a second signal, rustow saves no record of this run. Then the next `apply` adopts the destinations that are correct.

## Deploy output

`apply`, `link`, `file apply`, `template apply`, `unlink` and `undeploy` print one line for each item, then a summary. Conflicts and errors are not in the item list. They come after it, below a "Conflicts:" line, before the summary. `-q` prints only this block. The items that a first signal kept from running share one line in this block, for example "error interrupted before 2905 items; nothing changed". JSON gives each of them, with the detail "interrupted before this item; nothing changed". A dry run summary starts with "dry run, nothing written: ". When the abort policy stops a run, the summary starts with "conflicts found", "errors found" or "conflicts and errors found", then ", nothing written: ".

Human output escapes control characters in names and messages, on stdout and stderr: a newline shows as `\n`, a tab as `\t`, a carriage return as `\r`, and any other control character (for example ESC) as `\xNN`. A Unicode bidirectional control (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069) shows as `\u{NNNN}`, for example `\u{202e}`. A backslash shows as `\\`, so the name `tab\there` and a name with a real tab look different. So a file name cannot make a line that looks like a report line, or look like another name. JSON output keeps the names as they are; JSON escapes them itself.

With `--json` they print one object: `dry_run`, `aborted`, `items` (each with `source`, `dest`, `mode`, `action` and `detail`), `summary` (`changed`, `unchanged`, `adopted`, `conflicts`, `errors`) and `warnings` (each with `source` and `reason`; for `unlink` and `undeploy`, only the records under another target, see [status](#status)). `dry_run` is true only with `-n`. `aborted` is true when the abort policy stopped the run before it wrote anything.

`apply`, `link`, `file apply` and `template apply` also report recorded destinations of their modes whose source is gone, for example "orphaned ~/.x <- .x (link): source removed; `rustow undeploy .x` removes it". In JSON the item has the action `orphaned`. rustow removes nothing, and the exit code does not change. `rustow undeploy orphaned` removes them.

These commands remove the recorded destinations of their modes that a matching [`[[global_rules]]`](configuration.md#global_rules) entry now ignores (UNWANTED in `status`), for example "remove ~/.gitconfig <- .gitconfig (link)". They remove them as `undeploy` does: a destination that changed since rustow deployed it stays, and the item is a conflict, also with `--force`. A path argument selects only the UNWANTED destinations at or below it.

When rustow cannot write the state file, these commands still print the item report and the summary. Then the state error goes to stderr, and the exit code is 4.

## status

States: LINKED, COPIED, TEMPLATED (clean); MISSING, OUTDATED, MODIFIED, CONFLICT, UNMANAGED, ERROR (rustow cannot compute the desired state, or cannot write the destination directory, or cannot give a home file the owner or group that it needs: only root can give a file to another user or to a group that you are not in), ORPHANED (recorded, source removed; the detail is "source removed; `rustow undeploy <source>` removes it". For a template whose [meta condition](templates.md#meta-block) became false, the detail names the condition instead. When the path is still there but is not a source, the detail says why: "source is ignored by .rustowignore", "source is reserved and can never be deployed" or "source is a directory, not a file". When the source deploys to another destination now (a changed [`destination`](configuration.md#destination)), the detail is "the source deploys to another destination now; `rustow undeploy orphaned <source>` removes it": `undeploy <source>` would remove the new destination too. A copy whose `[[files]]` entry or `file add` registration names such a path is ORPHANED too, and its SKIPPED row stays), UNWANTED (recorded, and a matching [`[[global_rules]]`](configuration.md#global_rules) entry now ignores the source: it is not for this host. The detail is "ignored by [[global_rules]] #N (…); `rustow apply` removes it"), SKIPPED (a [skipped source](#skipped-sources) in the selection, or a template whose meta condition is false on this machine; the detail is the reason. A recorded destination whose source is below an unreadable directory is SKIPPED too, with the reason of the directory: rustow cannot tell if the source is still there), IGNORED (with `--ignored` or `-I`; a path argument selects the ignored paths at or below it, and the ignored directory above it. With `--ignored`, a path argument may name an ignored path; without it, that is a usage error). Clean rows are hidden unless `-v`. SKIPPED and IGNORED rows always show, and they do not need attention. The summary counts skipped sources and ignored paths apart, for example "1 ok, 1 skipped, 0 need attention" or "1 ok, 1 ignored, 0 need attention". Exit 0 when clean, 1 when attention is needed. JSON output never contains content.

MODIFIED means that the destination, or the cache entry behind rustow's link, changed since rustow last applied it. When the desired content changed too, `status` shows CONFLICT: "source and destination both changed since rustow last applied it". Another CONFLICT row has the detail that `apply` gives, for example "existing destination is not managed by rustow (broken symlink to gone)", or "cache entry: …" for a conflict of the cache entry.

The state can record a destination that is not under the current target, for example after you change `defaults.target` or use `--target` once. `status`, `unlink` and `undeploy` do not show or remove it. They print a warning for each such record, with the command that removes it: "warning: .bashrc: deployed to /home/me/.bashrc, which is not under the current target; `rustow --target /home/me undeploy .bashrc` removes it". For a system file, the command has `--root-target`. The warnings do not change the exit code. With `--json`, `status` puts them in a `warnings` array.

## diff

`diff` uses the same plan as `apply`. It prints unified diffs for copies and cache entries. For symlinks and metadata it prints descriptive lines, for example `~/.x: metadata mode 0600 uid 1000 gid 1000 -> mode 0640`. It summarizes binary files. A missing file whose wanted content is empty shows only the two header lines, `--- /dev/null` and `+++ b/<dest>`. It can print secrets. Exit 0, 1 or 4.

`diff` reads the content of a file only when its hash differs from the wanted one. It shows content up to 1 MiB. When the current file or the wanted content is larger, it prints one line with both sizes instead, for example "~/.big: differ (0 → 2097152 bytes); too large to show". A missing file counts as 0 bytes.

When the source and the destination both changed, `diff` prints "<dest>: conflict: source and destination both changed since rustow last applied it" before the content diff. When rustow cannot render or decrypt an item, it prints "rustow: <source>: cannot compute desired content: <message>" to stderr, and the exit code is 4. For a destination that you cannot read and that would change, it prints "rustow: <dest>: cannot read the destination (Permission denied); elevated privileges may be required" to stderr and goes on with the other items; the exit code is 4.

`diff --json` and `file diff --json` print `{"items": [...], "warnings": [...]}`, with one object for each item that differs: `dest`, `source`, `mode`, `kind`, `detail`, `binary` and `diff`. `kind` is the status word in lower case (`missing`, `outdated`, `modified`, `conflict`, …), or `metadata` when only the metadata differs. A render or decrypt error has the kind `error`, with the message in `detail`. The text in `diff` names the destination by its absolute path, as `dest` does (`--- a//home/me/.x`). The `diff` field holds the content, so it can hold secrets. The exit codes are the same: 0, 1 or 4.

## check and doctor

`check` is offline. It checks the configuration, ignore rules, registrations, collisions, the `owner` and `group` names of `[[files]]` entries, template rules and template meta blocks, and the [trust](security.md#trust-rule) of the sources of system files. It renders plaintext templates, and reports a plaintext template that is not valid UTF-8, as `apply` does. It never decrypts. Exit 0, 1 or 2. It prints a warning for each [skipped source](#skipped-sources). A warning is not a problem and does not change the exit code. Exception: a mistake in a template [meta block](templates.md#meta-block) is a problem. `check --json` prints `sources`, `problems` and `warnings`.

`doctor` shows the operating system, the distribution and the [class](configuration.md#local-file) of the machine. It checks the repository, the configuration, the safety of cache and state directories, target writability, privileges, the owner of the backup directories, temporary files that an interrupted run left, age identity files, the GnuPG home and `gpg` in `PATH`. It exits with 1 on any failure.

- Each directory under `<state_dir>/backups` that another user owns gets a "backups" warning: a backup into it fails. The warning gives the command that gives it back to you, for example "give it back with `sudo chown -R 1000 -- <path>`".

## Temporary files of an interrupted run

rustow writes each file through a temporary file (`.rustow-tmp-…`) in the same directory. While a command holds the repository lock, rustow first adds the path of each temporary file to `<state_dir>/<repo-id>.pending`, and syncs it. A run that ends normally has no temporary file left and removes that journal. A run that dies (killed, power loss) can leave temporary files. rustow never deploys them: their names are reserved.

- The next command that changes files (it takes the lock) removes each leftover that the journal lists, and prints "note: removed <path>: a temporary file that an interrupted run left".
- A leftover that you cannot remove (for example a file of the sudo helper in `/etc`) stays, and so does its line in the journal. rustow prints the command that removes it: "<path>: a temporary file that an interrupted run left; remove it with `sudo rm -- <path>`". In the command, the shell reads the path back to the same bytes. A path with only letters, digits and `/._-+:@%,=` stays as it is. Another path is in single quotes. A path with a character that human output escapes (a control character, a bidirectional control or a backslash) is in `$'...'` (bash, zsh), with `\xHH` for each byte that is not printable ASCII, for example `sudo rm -- $'/etc/a\x1bb/.rustow-tmp-…'`. rustow never runs sudo only to clean up.
- rustow looks at a leftover only through its directory, walked with the [trust rule](security.md#trust-rule). When that walk is blocked (for example, a symlink on the way that another user owns, or a directory that changed), rustow does not look and gives no command: "<path>: cannot look for a temporary file that an interrupted run left: <dir>: <reason>". The line stays in the journal.
- The sudo helper renames or removes the temporary file of a job before it answers. The helper first prints a line that says that it runs, and rustow sends no job before that line. So rustow drops the journal line of each job that the helper answered, and of each job that rustow did not send: also every job when sudo stopped before the helper started (for example, after a wrong password). A job that rustow sent to the running helper and that got no answer keeps its line, because rustow cannot tell if the helper started it (for example, the helper was killed).
- Such a leftover can be in a directory that you cannot search. Then rustow cannot see that it is gone. After you remove it, remove `<state_dir>/<repo-id>.pending` too.
- `doctor` shows a "temp file" warning for each leftover, with the same advice.
- When rustow cannot start the journal (for example, the state directory is read-only), it prints "warning: …; the temporary files of this run are not journaled" and goes on.
- `init` and `state export` do not take the lock, so they journal nothing. `enc` keeps the plaintext under a temporary name while it checks it; that file is not journaled, because it can be your only copy.
- `doctor` also shows each file in the repository (outside `.git`) whose name starts with `.rustow-tmp-` and that the journal does not list: "<path>: an interrupted run left it, and it can hold the plaintext of a file that `rustow enc` encrypted; rustow never removes it. Look at it, then rename it back to its old name or remove it". See [encrypt a file](encryption.md#encrypt-a-file).

## unlink and undeploy

`unlink` removes link-mode records and folded directory links whose symlink still has the recorded text. `undeploy` removes all modes. It removes a copy only if the content hash is unchanged. With a template or decrypted link, it also removes the cache entry behind it when that is unchanged; an entry that you edited through the link stays, and the next `apply` reports it. A system file that you cannot read goes through the sudo helper, which checks the hash as root. An item that fails does not stop the others. Both accept sources that you removed from the repository. If you replaced a folded directory link yourself, they forget its record and leave what is there. They do the same when a directory above a destination now resolves inside the repository or its cache (for example, you replaced it with a symlink into the repository): what is there is a source, so they never remove it. They also forget the record of a destination that is gone. In all these cases the item line is "forget <dest> <- <source> (<mode>): gone or replaced; record forgotten, anything there left in place".

rustow also removes parent directories that it created, only when they are empty. When you remove such a directory yourself, the next `apply`, `link`, `file apply`, `template apply`, `unlink` or `undeploy` forgets it. A directory that you make there later is yours.

A destination that changed stays in place, and the item is a conflict. Under the default policy (`skip`), rustow removes the other items. Under `--on-conflict abort`, it removes nothing when any item is a conflict or an error. `unlink` and `undeploy` do not take `--backup`, `--force`, `--on-conflict backup` or `--on-conflict overwrite`: they exit 2. Move or remove a changed destination yourself.

`undeploy` without a path removes every managed destination. So a real run asks first. It prints the list on stderr, then "Remove N destinations? [y/N]". Only `y` or `yes` continues. Upper or lower case and spaces before or after the word are accepted, for example `Y` or ` YES`. Any other answer prints "cancelled, nothing removed" and exits 0. Use `--yes` (`-y`) to skip the question. Without a terminal on stdin and without `--yes`, rustow removes nothing and exits 2. rustow does not ask for `--dry-run`, for a path argument, for `unlink`, or when nothing would be removed.

## cache clean

Removes this repository's cache entries that no recorded symlink uses, and empty directories. It also removes stale `enc edit` workspaces: only directories named `edit-*` that you own, that hold a `.lock` file, and that no running edit uses. It never follows symlinks.

## state export and import

The state file of one machine holds registrations: `file add` copies and copy-mode `link` links. To use them on another machine:

```sh
rustow state export regs.json      # on the old machine (no FILE or "-": print to stdout)
rustow state import regs.json      # on the new machine ("-" reads stdin)
```

The export is JSON: `{"version": 1, "files": [...], "links": [...]}`. It holds repository-relative paths only. The records of deployed files stay out: they belong to one machine. `import` adds each registration that is not there yet and prints it. It removes nothing. A file has one registration: a path in both lists imports as a copy, and an imported copy replaces a link registration of the same path. A link of a registered copy exits 2, as `rustow link <path>` does. It checks each `files` path as `file add` does, and each `links` path as `rustow link <path>` does: the path must name one file that can deploy that way. It rejects a bad path, an unknown version or an unknown key with exit 2. The message names the path and the reason. Then it changes nothing. `import` reads at most 512 MiB. A larger input, or a FILE that is not a regular file (a directory, a FIFO, a device such as `/dev/zero`), is refused with exit 2. The state file has the same limit: a state file that is larger, or that is not a regular file (also a symlink, which rustow never follows there), stops every command with exit 2. `import -n` shows what it would add. `export` has no `--dry-run`. `export FILE` makes a new file. When FILE exists, it exits 2 and changes nothing; add `--force` to replace FILE.

## state adopt

The state file belongs to the repository path. After you move the repository (`mv ~/dotfiles ~/dotfiles2`), rustow finds no state for the new path. While this repository has no state file, and rustow finds a state file whose recorded repository path does not exist any more, each command prints a notice:

```
note: the state of a moved repository was found: /home/me/dotfiles; run `rustow state adopt /home/me/dotfiles` to take it over
```

The notice stops when a command saves a state for the new path, for example the first `apply` there. `adopt` then refuses, because this repository has a state. To adopt the old state after that, move the new state file away first.

`rustow state adopt OLD_ROOT` takes the lock. It reads the state of OLD_ROOT with the same checks as every command. It sets the repository path to this repository, and moves the cache entries of the old path to the cache entries of this repository. It saves the result as the state of this repository. It keeps the old file as `<state_dir>/backups/<old-repo-id>/state-adopted.json`. It removes the old lock file `<state_dir>/<old-repo-id>.lock`, unless another run holds it. Then run `rustow apply`: it updates rustow's links to the new path. Copies and registrations stay. `adopt -n` shows what it would do.

`adopt` refuses with exit 2 when OLD_ROOT still exists, when there is no state for OLD_ROOT, or when this repository already has a state file (move it away first). A corrupt, foreign or newer old state exits 4, as for every command. The notice also shows for the state of a repository that you removed: move that file away from the state directory.
