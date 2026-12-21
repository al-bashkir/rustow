# Changelog

This file lists the changes that a user of rustow can see. Each version number links to all its commits. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

rustow is below version 1.0, so a minor version can change behavior. **Breaking** marks a change that can stop a setup that worked before, or that makes the same command do something else.

## [Unreleased]

### Fixed

- The install instructions use the new name of the Homebrew tap, `al-bashkir/tap`.

## [0.13.0] - 2026-12-20

### Added

- `rustow import PATH...` puts existing files into the repository and deploys them back to their place. It works from any directory. `--link`, `--copy` and `--template` select how the file deploys.
- `rustow.local.toml` holds the class and the variables of one machine. Its variables win over `[vars]` and `[[global_rules]]`. rustow never deploys this file, and `rustow init` adds it to `.gitignore` and `.rustowignore`.
- `distro` (the ID of the Linux distribution) and `class` (from `rustow.local.toml`) are new facts for templates, `[[global_rules]]` and template meta blocks.
- `--on-conflict ask` asks about each conflict before the first change: skip, backup, overwrite, diff or quit. `on_conflict = "ask"` in `[defaults]` makes this the default on a terminal.
- `doctor` shows the operating system, the distribution, the class and whether the local file exists.

### Changed

- When a file is in the way of a link, `diff` compares it with the content behind the link. Before, it only named the file. So `diff` can now print the content of such a file.
- When a cache entry was edited, `apply` and `status` name it in the conflict.

### Fixed

- The zsh completion keeps a typed `~/`.

### Security

- `serde_json` is updated for RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.

## [0.12.0] - 2026-12-07

This version makes the [trust rule](docs/security.md#trust-rule) stricter. Some setups that worked before now stop with a message that names the path and the cause.

### Changed

- **Breaking:** rustow no longer keeps the owner, group or mode of a destination that another user owns, and it no longer adopts such a file. Root, you and the configured owner do not count as another user. A system file that a service account owns now needs `owner` and `group` in its entry. Without them, its next change makes it `root:root` with the mode of the source.
- A directory that holds an entry whose name is not UTF-8 does not fold. An existing fold of such a directory unfolds at the next `apply`.

### Security

- **Breaking:** the trust rule also checks each symlink on a trusted path: its owner and the directory that holds it. This applies to repository markers, configuration files, link targets and folded directories.
- **Breaking:** rustow refuses a GnuPG home below a directory that another user can write.
- rustow does not remove a system file when another user can change its source in the repository.
- rustow makes its cache, state and backup directories only inside the directory that passed the trust rule.
- When rustow creates a directory, it sets the mode only of the directory that it made.

## [0.11.1] - 2026-11-24

The changes of 0.11.0, with binaries. It adds only a fix to a test that failed on macOS.

## [0.11.0] - 2026-11-24

This version has a tag but no binaries, because its release run failed. Use 0.11.1.

### Changed

- **Breaking:** a build from source needs Rust 1.100. Before, it needed Rust 1.99.

### Security

- **Breaking:** rustow refuses a state file that another user can change.
- **Breaking:** rustow refuses a repository that it found from the working directory when another user can change its `rustow.toml`, its `.rustowignore` or a directory above them. Use `--repo` or `RUSTOW_REPO` to select such a repository yourself.
- **Breaking:** rustow refuses a cache, state or backup directory below a directory in which another user can rename entries.
- rustow does not deploy or remove a system file when another user can change `rustow.toml` or `.rustowignore`. Before, it checked only `rustow.toml`, and only for a deploy.
- A directory does not fold when another user can change an entry below it. An existing fold with such an entry is a conflict.
- When only the owner or the mode of a destination must change and another user owns the file, rustow writes a new file. Before, it changed the existing file, which that user could still have open.

## [0.10.0] - 2026-11-22

### Added

- `status`, `doctor`, `init`, `file add`, `file remove`, `cache clean`, `state import`, `state adopt`, `enc` and `enc edit` color their status words on a terminal. They also accept `--no-color`.

## [0.9.0] - 2026-11-21

### Changed

- **Breaking:** `apply`, `link`, `file apply` and `template apply` remove a deployed path that a matching `[[global_rules]]` entry now ignores. A destination that you changed stays and is a conflict. `status` shows the path as UNWANTED before the removal. In 0.8.0, rustow kept the path.

## [0.8.0] - 2026-11-21

### Changed

- A deployed path that a matching `[[global_rules]]` entry now ignores is no longer ORPHANED, and `undeploy orphaned` keeps it.

## [0.7.0] - 2026-11-21

### Added

- `meta.type` in a template meta block selects `"link"` or `"copy"`.
- `meta.destination` in a template meta block sets the path of the deployed file.

## [0.6.1] - 2026-11-19

### Fixed

- A curses pinentry works without `GPG_TTY`. rustow gives `gpg` the terminal on standard input. A `GPG_TTY` that you set has priority.

## [0.6.0] - 2026-11-19

### Changed

- **Breaking:** rustow can ask for a passphrase when standard input is a terminal, also without `--interactive`. A run without a terminal, such as a cron job, still fails at once. For the old behavior on a terminal, add `</dev/null`.

### Security

- rustow refuses a group-writable path when it cannot read the ACL of the path. Before, it took this as "no ACL".
- A release contains only the archives of the build job.

## [0.5.0] - 2026-11-16

### Added

- `destination` in `[[files]]`, `[[template_rules]]` and `[[file_rules]]` deploys a source to another path.

### Changed

- When a source now deploys to another destination, rustow reports the old destination as ORPHANED. `undeploy orphaned` removes it.

### Fixed

- `enc` also renames the matching `[[file_rules]]` entry.

### Security

- **Breaking:** rustow does not install a system file when another user can change `rustow.toml`.
- **Breaking:** rustow follows a symlink above a destination only when no other user can change the directory that holds the symlink.
- `cache clean` does not follow a symlink inside the cache. Before, such a symlink could make it delete files outside the cache.
- rustow does not change the owner or the mode of a file that has more than one hard link.

## [0.4.0] - 2026-11-15

### Added

- `sources = [...]` in `[[file_rules]]` and `[[template_rules]]` gives several sources the same settings.
- `rustow undeploy orphaned [PATH]...` removes the destinations that `status` shows as ORPHANED.

## [0.3.1] - 2026-11-14

### Fixed

- The shell completion offers options only after you type `-`.

## [0.3.0] - 2026-11-14

### Added

- Short forms for most long options, for example `-r` for `--repo`, `-t` for `--target`, `-j` for `--json`, `-b` for `--backup` and `-f` for `--force`.

### Changed

- **Breaking:** `--backup`, `--force` and `--on-conflict` belong to the commands that resolve conflicts. Write them after the command: `rustow apply --force`. Before a command, or on another command, they exit 2.
- **Breaking:** a command refuses a global option that it does not use, for example `rustow status -n`. Before, it ignored the option.
- The help and the shell completion show the options of the command before the global options.

### Fixed

- rustow removes the encryption record of a source that no longer exists.

## [0.2.2] - 2026-11-14

This is the first version after 0.1.0 with binaries. It contains the changes of 0.2.0.

### Fixed

- On macOS, rustow can compare a system file in a directory that you cannot search. Before, it was an error.

## [0.2.1] - 2026-11-14

This version has a tag but no binaries, because its release run failed. It changes only a test. Use 0.2.2.

## [0.2.0] - 2026-11-14

This version has a tag but no binaries, because its release run failed. Use 0.2.2.

### Added

- rustow writes a system file that you cannot write through `sudo`. It calls `sudo` once per run, and only for these files. `RUSTOW_SUDO` names another program.
- `[[global_rules]]` sets variables and ignore patterns for some machines only. The conditions are `os`, `arch`, `family`, `hostname` and `username`.
- `mode = "copy"` in `[defaults]` stops `apply` from making new links. `rustow link <path>` then adds one link.
- `[[files]]` entries can set `mode`, `owner` and `group`.
- `rustow state export` and `rustow state import` move the registrations of `file add` and `link` to another machine.
- `rustow state adopt` takes over the state of a repository that you moved.
- The shell completion offers repository paths, dotfiles included.
- `undeploy --yes` removes everything without a question.

### Changed

- **Breaking:** `.rustow.toml` is now `rustow.toml`, and `.rustowroot/` is now `rustowroot/`. A repository with an old name stops each command with exit 2 and a hint to rename it.
- **Breaking:** the default conflict policy is `skip`. rustow deploys the items without a conflict and lists the conflicts at the end. `--on-conflict abort` gives the old behavior: it changes nothing when there is a conflict.
- **Breaking:** `undeploy` without a path asks before it removes everything. Without a terminal, it needs `--yes`.
- **Breaking:** rustow refuses to run under `sudo` for another user, unless you give `--target`. Run it as yourself.
- **Breaking:** `file add` saves the registration in the state of this machine. It no longer edits `rustow.toml`. The `[[files]]` entries that you have still work.
- `unlink` and `undeploy` refuse `--backup` and `--force`. Before, these options had no effect there.
- A copy no longer has a cache entry. So `cache clean` no longer makes an unchanged copy OUTDATED, and a decrypted copy leaves no second plaintext file in the cache.
- Human output escapes control characters, backslashes and bidirectional controls in names.
- An empty `NO_COLOR` keeps the colors on.
- `file list --json` and `template list --json` give absolute destination paths.

### Fixed

- Large repositories are much faster: the time to plan no longer grows with the square of the number of files. Deep directory trees and runs with many path arguments are faster too.
- Copies, templates and encrypted files need less memory.
- One unreadable directory, or one name that is not UTF-8, no longer stops every command. rustow skips it with a warning.
- rustow adopts a folded directory link that has no state record, for example one that GNU Stow made.
- rustow reads armored age files (`age -a`).
- A template that would run without end stops at a fixed limit. Only this template fails.
- `status` and `apply` report a registered copy as ORPHANED when its source is gone.
- `undeploy` also removes the unchanged cache entry behind a link. Before, a later `apply` could stop with a conflict.
- `undeploy` no longer removes a source file through a symlink into the repository.
- An interrupted run no longer leaves its temporary files for good. The next run removes them, or names the ones that need `sudo`.
- A signal during `enc` no longer leaves the plaintext in a hidden file. A signal during `enc edit` cancels the edit.
- A failed `--backup` to another file system no longer leaves a truncated backup.
- A failed item removes the empty directories that it created.
- A symlinked `rustow.toml` stays a symlink when a command edits it.
- The messages for a locked key, a wrong passphrase, a cancelled pinentry and a template error name the cause.
- `check` reports a template that is not valid UTF-8, and an unknown owner or group in a template meta block.
- `diff` reports a missing file whose wanted content is empty.

### Security

- **Breaking:** rustow refuses a system file when another user can change its source in the repository. `--force` does not change this.
- **Breaking:** rustow follows a symlink in a target path, or above a destination, only when it passes the trust rule.
- The trust rule reads POSIX ACLs on Linux. It also counts an account whose primary group is your private group.
- rustow does not start `gpg` or the editor from an empty or relative `PATH` entry.
- rustow changes a destination only through the directory that it checked in the plan. A directory that another user swaps during the run is refused.
- The directories that rustow creates have a fixed mode that does not depend on the umask.
- A new system file is not writable for its group or for others, unless you set `mode`.
- rustow reads its configuration, ignore and state files with a size limit, and only when they are regular files.

## [0.1.0] - 2026-11-12

The first release.

### Added

- `rustow apply` deploys a repository that mirrors your home directory. Each file is a symlink by default.
- Copies: `rustow file add` registers a file that must stay a regular file.
- Templates: a `.tmpl` file is rendered with MiniJinja. A meta block sets conditions, mode, owner and group.
- Encrypted files: `.age` files with the built-in age, and `.gpg` files with the installed `gpg`. `rustow enc` encrypts a file, and `rustow enc edit` edits an encrypted one.
- System files: files under `.rustowroot/` deploy to `/`, only as copies.
- Directory folding: one link for a whole directory where this is safe. `[[file_rules]]` controls it.
- Conflict policies: `abort` (the default), `skip`, `backup` and `overwrite`.
- `status`, `diff`, `check` and `doctor` show differences and problems. Each has `--json` output.
- `init`, `link`, `unlink`, `undeploy`, `cache clean` and `completions`.
- `.rustowignore` with gitignore syntax.
- Binaries for Linux (x86_64 and aarch64) and macOS (Apple silicon).

[Unreleased]: https://github.com/al-bashkir/rustow/compare/v0.13.0...HEAD
[0.13.0]: https://github.com/al-bashkir/rustow/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/al-bashkir/rustow/compare/v0.11.1...v0.12.0
[0.11.1]: https://github.com/al-bashkir/rustow/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/al-bashkir/rustow/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/al-bashkir/rustow/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/al-bashkir/rustow/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/al-bashkir/rustow/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/al-bashkir/rustow/compare/v0.6.1...v0.7.0
[0.6.1]: https://github.com/al-bashkir/rustow/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/al-bashkir/rustow/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/al-bashkir/rustow/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/al-bashkir/rustow/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/al-bashkir/rustow/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/al-bashkir/rustow/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/al-bashkir/rustow/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/al-bashkir/rustow/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/al-bashkir/rustow/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/al-bashkir/rustow/commits/v0.1.0
