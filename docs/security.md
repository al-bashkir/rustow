# Security

## What rustow does

- It runs `sudo` only to start its own helper, and only for system files that you cannot write (see [system files](system-files.md#privileges)). It never runs commands from templates.
- It finds `gpg`, the sudo program and the `enc edit` editor only in the absolute directories of `PATH`, and it starts the program by its absolute path. It skips an empty or relative `PATH` entry (`.`, `bin`), because such an entry names the current directory, often the repository. A name with a `/` (for example `VISUAL=./ed`) starts as given.
- It writes files with a temporary file in the same directory (mode 0600), then `fchown`/`fchmod`, `fsync` and `rename`. It never follows a symlink at the final destination.
- It writes only the content that it planned. Before the rename, it checks the hash of the temporary file against the plan. A copied source that changed during the run fails its item with "content changed while rustow was running; left unchanged". The sudo helper does the same with the content that it gets on its pipe.
- It changes a destination only through the directory that it planned. Before the change, it opens that directory again, one component at a time, with the [trust rule](#trust-rule) for symlinked ancestors. It refuses a directory with another device or inode, also one that a symlink now reaches: the item fails with "changed while rustow was running; left unchanged", and nothing is written. The sudo helper does the same with your rule, not root's.
- It deploys system files (`rustowroot/`) only as copies. A symlink into a private cache is unusable for other programs. A symlink into a user-writable repository or cache is unsafe.
- It checks every symlink before it plans it, and every symlinked ancestor of a destination before it follows it. See [Trust rule](#trust-rule).
- It never changes a destination that resolves inside the repository, the cache or the state directory.
- It creates the directories of a destination with an exact mode, whatever the umask: 0755, or 0700 for `~/.ssh`, `~/.gnupg` and everything below them, and for an encrypted home source. A system directory (`rustowroot/`) is always 0755, also for an encrypted file: the file's own mode protects it, and the programs that read it must reach it. A setgid bit that a new directory inherits is removed.
- It creates private cache (0700/0600) and state (0700/0600) directories. It removes every bit beyond the owner's from them, also a setgid bit that they inherit. The same applies to each missing directory above them that it creates, for example `~/.local/state`. It refuses a cache root or state directory that you do not own, and one below a directory that fails the [trust rule](#trust-rule): another user who could rename a directory above it could swap it while rustow works. Below the cache root, each directory must be a real directory that you own: rustow refuses a symlink there (for example `.rustowcache/rendered -> /etc`), so cache content cannot be written outside the cache.
- It refuses a state file that fails the [trust rule](#trust-rule), for example one that others can write, with exit 2: the state decides what rustow removes.
- It checks identity files (owner, mode, location), the GnuPG home and the directories above it.
- It never prints decrypted content, except in `diff` (explicit command) and in the editor workspace of `enc edit`.

## Trust rule

A symlink must point only at a file that other users cannot change. rustow checks each path on the chain of the link target: the repository source of an ordinary link, or the cache entry of a template or a decrypted file. A symlink on the chain must pass the checks of a symlinked ancestor (see below): the directory that holds it passes the rule, and root or you own it. Only home files deploy as symlinks. System files are always copies; the rule checks their sources (see below).

A folded directory link shows every entry below the directory, so each entry must pass the rule too. A directory with an entry that fails does not fold: each file deploys as its own link, and the one that fails is a conflict. A folded link that is already there stays, because rustow unfolds only when it can deploy every file below it again. `apply` then reports the entry as a conflict.

- Each path must be owned by root or by the owner of the destination directory. Otherwise the cause is "<path> is owned by uid N, not by root or uid M".
- No path may be writable by others. A sticky directory that root owns, such as `/tmp`, is the exception.
- A path may be writable by its group only when that group is the user-private group of the owner: the primary group of the owner, with the owner's name and no other members. An account in `/etc/passwd` whose primary group it is counts as a member. Thus a repository made with the default umask 002 of such systems is trusted.
- On Linux, a path with a POSIX ACL may not be writable by its group bits. With an ACL, these bits are the ACL mask: the most that each user and group in the ACL may do. Otherwise the cause is "<path> has an ACL that can give write access to other users; run `setfacl -b <path>`". When rustow cannot read the ACL of such a path, for example because `/proc` is not mounted, the path fails too: "cannot read the ACL of <path>, which can give write access to other users: …". rustow does not read macOS ACLs.

When a check fails, the item is a conflict. The message starts with "untrusted link target: repository source: …" or "untrusted link target: cache entry: …". It gives the path and the cause, for example "writable by others" or "writable by group N, which is not the private group of uid M; run `chmod g-w <path>`". It also tells you to copy the file instead.

rustow checks each path of a chain once in a command, while it plans: the result counts for every link target below that path.

The same rule protects system files. rustow installs and removes system files as root, so their repository sources, `rustow.toml`, `rustow.local.toml` and `.rustowignore` must pass the rule for you: each path on their chains is owned by root or by you, and only your user-private group may write it. `rustow.toml` decides the destination, the owner, the mode and the `[vars]` of system files, and which ones a `[[global_rules]]` entry removes. `rustow.local.toml` decides the class and can change each variable. `.rustowignore` decides which system sources exist. When one of them is a symlink, rustow checks the file that it names, the directory that holds the symlink and the owner of the symlink. Otherwise each system item is a conflict, also with `--force` or `--backup`: "untrusted source: <path> is writable by others; another user can change what rustow installs as root". A system file that a command would remove stays in place, also when its source is gone and a directory above it fails the rule: "untrusted source: …; another user can change what rustow removes as root". `check` reports the problem for each system source that it finds.

A destination can have a symlinked ancestor directory, for example `~/.config` that points to another disk. rustow opens the directories above a destination one at a time and never follows a symlink by accident. It follows a symlinked ancestor only when all three checks pass for the current user:

- The directory that holds the symlink passes the same rule, so no other user can swap the symlink there while rustow reads it. A root-owned sticky directory such as `/tmp` passes. Otherwise the item is a conflict: "symlink is not safe: …".
- The symlink itself is owned by root or by you. Its mode bits do not count. Otherwise the item is a conflict: "symlink is not safe: …".
- Its target directory passes the same rule. Otherwise the item is a conflict: "symlink target is not safe: …".

A walk follows at most 40 symlinks. A dangling symlink blocks the item: "symlink does not resolve".

rustow walks the targets (`--target`, `--root-target`, `target` and `root_target`) in the same way. A target that fails the check stops every command with exit 2. The message names the target and the cause, for example "target /tmp/tt: symlink target is not safe: /tmp/open is writable by others".

## Error messages

- Configuration (TOML) errors show only the file, the line, the column and the key path. They never show the source line or a value.
- Validation messages can name schema values that are not secret, such as `mode`, `owner`, `engine`, `extension` and source paths.
- Error messages never show `[vars]` values.
- Template errors name the template and the line.

## Limits

- rustow does not erase data securely. After `rustow enc`, Git history, backups and deployed files keep the old plaintext.
- rustow has no transactional rollback. rustow saves the state file once, at the end of the run, also when SIGINT, SIGTERM or SIGHUP stops the run. After SIGKILL, rustow saves no record of the run. The next `apply` adopts the destinations that are correct.
- The state file holds content hashes. Treat it as sensitive metadata.
- The cache holds decrypted and rendered content on disk, with mode 0600, until `rustow cache clean` (see [plaintext lifetime](encryption.md#deployment)). Anyone who can read your account can read it.
- Trust of GnuPG keys is never overridden.
- `diff` can print secrets. `diff --json` includes the content too.

## Reporting

Report security issues to the maintainers in private.
