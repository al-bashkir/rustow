# System files

Files under `rustowroot/` mirror `/`. `rustowroot/etc/example/example.conf.tmpl` deploys to `/etc/example/example.conf`.

The `rustowroot` directory itself is never deployed.

## In short

- Put a system file under `rustowroot/`, at the path that it has in `/`. `rustow import /etc/x` does this for an existing file that you can read, and registers it as a copy on this machine. See [import](cli.md#import).
- System files are always copies, never symlinks.
- A template (`.tmpl`) deploys with no more setup. A plain file or an encrypted file must be registered first: `rustow file add rustowroot/etc/x`, or a `[[files]]` entry. Until then, rustow skips it with a warning.
- Run rustow as yourself. It asks `sudo` only for the files that you cannot write. A dry run never runs sudo.
- Set `owner`, `group` and `mode` in a `[[template_rules]]` or `[[files]]` entry. See the [example](#example).

## Root target

`--root-target DIR` (or `defaults.root_target`) replaces `/`. rustow prints a notice when it is not `/`. Tests use it.

## Privileges

Run rustow as yourself. Your HOME, your state, your keys and your cache stay in use. When a system file needs root, rustow asks `sudo` for it. A home file never uses sudo. A home destination that you cannot write fails with "…; elevated privileges may be required".

### When a file needs sudo

rustow plans as you. A system file needs sudo when:

- it must change and you cannot write its directory, or
- it must belong to another user, or to a group that you are not a member of. For example, a root-owned file in `/etc`, or `owner` or `group` in a template rule or a `[[files]]` entry.

A file of yours may get any of your own groups (your primary group and your supplementary groups) without sudo.

The plan and the dry run show these items with "via sudo". A dry run, `status` and `diff` never run sudo.

### How the sudo step works

1. `apply`, `file apply` and `template apply` write the other items first.
2. They run `sudo rustow __sudo-helper` once for all system files that need it. sudo asks for your password on the terminal.
3. rustow renders and decrypts as you. It sends the planned content to the helper on a pipe. A system file writes no cache entry. rustow reads a copied source again at that time.
4. The helper checks the hash of the content against the plan before it replaces the file. A source that changed during the run fails its item with "content changed while rustow was running".
5. The helper opens the planned directory again with your trust rule, checks the destination again, writes through that open directory, and verifies the result. When the directory is not the planned one any more (for example, someone replaced it while sudo asked for the password), the item fails with "changed while rustow was running" and nothing is written.
6. Your state records the result.

The helper prints a line that says that it runs. rustow sends the first file only after that line. So when sudo stops before the helper starts (for example, after a wrong password), nothing was sent. rustow sends one file at a time and waits for the result of that file before it sends the next one. So each result counts on its own: when sudo or the helper stops in the middle, the files that the helper reported stay recorded, and each later item fails.

`undeploy` removes such a system file, and the empty directories that rustow created for it, through the helper in the same way.

### When sudo fails

When sudo fails (wrong password, no terminal), each of these items fails with a message, for example "sudo failed (exit status: 1); system files that you cannot write need it". The other items stay done. The exit code is 4.

rustow waits for the sudo program (or `RUSTOW_SUDO`) and for each answer of the helper. It holds the repository lock all that time, so another rustow command on the same repository stops with "another rustow process is using this repository". A program that hangs blocks the run.

### Interruption

- The first SIGINT (Ctrl-C), SIGTERM or SIGHUP is noted. rustow waits for the answer to the current file, sends no more files and waits until the program exits.
- The helper catches these signals too (sudo passes a Ctrl-C at the terminal on to it). It finishes the current file and ends when rustow closes its input.
- The items that the helper did not get fail and share one output line, for example "error interrupted before 3 items; nothing changed". JSON gives each of them with the detail "interrupted before this item; nothing changed".
- A second signal exits at once with 130, and rustow saves no record of this run. The program can still run after that, and a file that the helper got already can still be written. The next run finds the desired content in that file and records it.
- At the password prompt, Ctrl-C stops sudo too.

### Other sudo programs

`RUSTOW_SUDO` names another program, for example `doas`. rustow runs `$RUSTOW_SUDO -- <rustow> __sudo-helper`. An empty `RUSTOW_SUDO` counts as unset. A name without a `/` (also the default `sudo`) is looked up in the absolute directories of `PATH` only.

### Backups

For `--backup`, rustow makes the backup directories as you before sudo starts. The helper never makes a directory. It only moves the old file into that directory. So the backup file of a root-owned system file is owned by root, but its directory is yours: you can remove it, and later backups work. Before the helper moves a file from a directory that you cannot search, it removes the permissions of the group and of others from it. So you cannot read the backup either. A file there with more than one name (a hard link) fails the item and stays unchanged: another name would change with it. rustow also never changes only the owner or the mode of a file that has more than one name.

### Temporary files

rustow chooses the name of each temporary file of the helper and journals it before the helper starts. When the helper dies in the middle of a file, the next run prints the command that removes the temporary file, for example "remove it with `sudo rm -- /etc/.rustow-tmp-…`". See [temporary files](cli.md#temporary-files-of-an-interrupted-run).

### What the helper refuses

The helper checks each job before it acts. It refuses:

- a path that is not absolute or that has an empty, `.` or `..` part,
- a directory or temporary name that is not one name, or a name with a NUL byte,
- a mode with a setuid, setgid or sticky bit (as the configuration does).

It writes nothing for such a job, and the item fails with "the sudo helper refuses this job: …". So an update through sudo of an existing file with such a bit fails too.

> [!WARNING]
> Anyone who may run `sudo rustow` may write any file as root. Do not allow rustow in sudoers without a password unless you mean that.

### Destinations that you cannot read

A system file can be unreadable for you, for example a `[[files]]` entry with `mode = "0640"`, `owner = "root"` and `group = "root"`. rustow plans as you, so it sees only the owner, the group and the mode of such a file. It compares the file with your state:

- The state records the content that rustow wrote last. When the desired content is that content and the metadata is as desired, the item is clean. `status` shows it as ok. With `-v`, the detail is "not readable by you; compared with the state". `apply` does not run sudo for it. `diff` shows nothing for it.
- When the desired content changed, the item is an update through sudo. The helper reads the file as root before it changes it. When the content is neither the recorded one nor the desired one (someone changed it), the item is a MODIFIED conflict: "destination was modified since rustow last applied it", and the file stays. With `--force`, the helper replaces it. With `--backup`, it saves it first.
- When only the desired mode, owner or group changed, the item is a metadata change through sudo. The helper reads the file as root in the same way. Other content than the recorded one is a MODIFIED conflict. `--force` and `--backup` resolve it as for an update: the helper writes the desired content and metadata, and `--backup` saves the old file first.
- When the state has no record of the file, the item is a conflict: "cannot read the destination; rustow has no record of it". `--force` and `--backup` replace it through sudo.
- `undeploy` removes such a file through the helper. The helper removes it only when its content is the recorded one. One item that fails never stops the other removals.
- `diff` cannot show the content. When only the mode, the owner or the group differs, it shows the metadata line, as for a file that you can read. For another change, it prints "rustow: <dest>: cannot read the destination (Permission denied); elevated privileges may be required" on stderr and goes on with the other items. The exit code is 4.

### Destinations in a directory that you cannot search

A system file can be in a directory that you cannot search, for example `/etc/sudoers.d` (mode 0750, owner root). rustow knows that directory, but it cannot see what is in it. (On macOS, rustow cannot open it. It gets the identity of the directory from the directory above it.) It compares the file with your state:

- When the state has no record of the file, the item is a create through sudo. The helper looks as root before it writes. When something other than the desired content is there already, the item is a conflict: "existing destination is not managed by rustow", and the file stays. `--force` and `--backup` resolve it, as for any foreign file. A directory or a special file there fails the item.
- The state records the content and the metadata (`mode`, `owner`, `group`) that rustow wrote last. When the desired content and metadata are the recorded ones, the item is clean. `status` shows it as ok. With `-v`, the detail is "not readable by you; compared with the state". `apply` does not run sudo for it. `diff` shows nothing for it.
- When the desired content or metadata changed, the item is an update through sudo. The helper checks the content as root, as for a file that you cannot read: other content is a MODIFIED conflict. rustow cannot see the owner, the group and the mode of the old file, so it does not keep them. The update sets the ones that `rustow.toml` gives. Without them, the file gets the owner root and the mode of a new file.
- `undeploy` and `diff` work as for a file that you cannot read.
- Only the last directory may be one that you cannot search. A system file deeper in it, or in a new directory below it, is a conflict: "a parent directory is blocked: <dir>: Permission denied".

Do not run rustow itself with `sudo`. Then HOME and the state directory are root's, so rustow would link your home files into `/root`. When rustow runs as root and `$SUDO_USER` names another user, every command except `completions` stops with exit 2: "do not run rustow with sudo: it would use root's home and root's state for the dotfiles of alice; run rustow as alice: it asks for sudo when a system file needs it (pass --target to deploy into root's home on purpose)". With an explicit `--target`, rustow runs. A real root login has no `$SUDO_USER`, so it is not affected.

## Copies only

A system file never deploys as a symlink. A symlink into a private cache is unusable: cache directories have mode 0700 and cache files 0600, so other programs get "Permission denied". A symlink into a user-writable repository or cache is unsafe: that user can change a system file.

- A template without a `[[template_rules]]` entry deploys as `template+copy`. A new file gets mode 0644, or 0600 when the template is encrypted. An update keeps the mode, owner and group of the existing file, unless another user (not root, not you, not the configured owner) owns it: then the file gets the metadata of a new file. A system file of a service account needs `owner` (and `group`) in a rule or in the template meta, or its next change makes it `root:root` with mode 0644.
- rustow creates a missing system directory with mode 0755, whatever the umask. This is also true for an encrypted file: the file's own mode and group protect it, and the programs that read it must reach it.
- A template with a rule deploys as `template+copy` with the metadata of the rule. Settings in the template's [meta block](templates.md#meta-block), such as `{%- meta.owner = "root" %}`, do the same without a rule. `meta.type = "link"` is a mistake in a system template: rustow skips it with a warning.
- An ordinary or encrypted file must be registered with `rustow file add` or in `[[files]]`. It then deploys as `copy` or `decrypt+copy`. A new copy gets the mode of the source without write access for the group and others, and the group of the user who writes it (root through sudo), also in a setgid directory. A `[[files]]` entry can set `mode`, `owner` and `group`, as a template rule does. `rustow file add` writes the state of the user who runs it. Run it as the user who runs `apply`, or use `[[files]]`. See [file management](file-management.md#state-or-rustowtoml).
- An ordinary or encrypted file that is not registered does not deploy. rustow skips it and deploys the other sources. The exit code does not change. The warning tells you what to do: "warning: rustowroot/etc/x: system files deploy only as copies; register it with `rustow file add rustowroot/etc/x`". `status` shows the file as SKIPPED. You can leave a file unregistered on purpose.
- A command that names such a file, for example `rustow apply rustowroot/etc/x`, stops with exit 2: "source 'rustowroot/etc/x': system files deploy only as copies; register it with `rustow file add rustowroot/etc/x`". A directory argument, for example `rustowroot/etc/`, only warns.
- `rustow file add` works also while other system files are not registered yet.
- An ignored file gets no warning: rustow skips it before this check.

`rustow link` and `rustow unlink` take symlinks only, so they never deploy or remove a system file. `rustow file apply`, `rustow template apply` and `rustow apply` deploy system files. `rustow undeploy` removes them.

The [trust rule](security.md#trust-rule) checks the repository source of each system file that deploys, `rustow.toml`, `rustow.local.toml` and `.rustowignore`. rustow installs it as root, so a source that another user can change is a conflict: "untrusted source: …; another user can change what rustow installs as root". `--force` and `--backup` do not resolve it. `check` reports it. For the same reason, `apply` and `undeploy` leave a recorded system file in place while `rustow.toml`, `rustow.local.toml`, `.rustowignore` or the repository path of its source fails the rule (for a source that is gone, the deepest directory above it that exists): "untrusted source: …; another user can change what rustow removes as root".

## Cache of other users

The cache inside the repository belongs to the repository owner. When another user (normally root) runs rustow, it uses a private cache in its own state directory (`<state_dir>/cache`) and prints a notice. Root and user runs never share or block one cache.

## Ignoring

Patterns in `.rustowignore` match repository paths. `/rustowroot/etc/x` ignores `/etc/x`. An unanchored `*.bak` also matches inside `rustowroot/`.

## Folding

rustow never folds directories in `rustowroot/`.

## Example

```toml
[[template_rules]]
source = "rustowroot/etc/example/example.conf.tmpl"
mode = "0644"
# owner = "root"
# group = "root"

[[files]]
source = "rustowroot/etc/example/app.conf"
mode = "0640"
# owner = "root"
# group = "root"
```

```sh
rustow --root-target /tmp/root apply --dry-run
rustow apply rustowroot
```
