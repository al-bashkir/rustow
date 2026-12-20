# Configuration

The file is `<repo>/rustow.toml`. It is optional. Without it, rustow uses the defaults. If the file exists, it must contain `version = 1`.

`rustow.toml` and `.rustowignore` must be regular files of at most 16 MiB, in UTF-8. A symlink to a regular file is accepted. The commands that edit these files (`init`, `file remove`, `enc`) change the file that the symlink names, in its own directory, and keep the symlink. A directory, a FIFO, a device (for example a symlink to `/dev/zero`), a symlink that does not resolve or a larger file stops every command with exit 2. A dangling symlink is not a missing file: rustow does not fall back to the defaults. The message names the file and the cause.

rustow rejects unknown keys everywhere, except under `[vars]` and the `vars` of a `[[global_rules]]` entry. A configuration error gives exit code 2. A problem with one source or one `[[files]]` or `[[template_rules]]` entry is a warning instead: rustow skips that source and deploys the rest. See [skipped sources](cli.md#skipped-sources).

A TOML error reads `rustow.toml: line L, column C, key <path>: <message>`, for example `rustow.toml: line 7, column 22, key defaults.create_directories: invalid type, expected a boolean`. The key part is missing when rustow cannot find the key. The message never shows the source line or a value. Other validation messages can name values that are not secret, such as a `mode`, an `owner`, the `engine`, the `extension` or a source path. rustow never shows `[vars]` values.

## Full example

```toml
version = 1

[defaults]
target = "~"
root_target = "/"
cache_dir = ".rustowcache"
# state_dir = "~/.local/state/rustow"
create_directories = true
fold_directories = true
mode = "symlink"

[templates]
extension = ".tmpl"
engine = "minijinja"

[encryption]
backend = "age"
recipients = []
identity_files = ["~/.config/rustow/age/identity.txt"]

[encryption.gpg]
recipients = []
# homedir = "~/.gnupg"

[vars]
editor = "nvim"

[vars.git]
user_name = "Example User"

[[files]]
source = ".config/example/settings.json"

[[template_rules]]
source = ".ssh/config.tmpl"
mode = "0600"

[[global_rules]]
os = "macos"
vars = { editor = "vim" }
ignore = [".config/foot/"]
```

## `[defaults]`

| Key                  | Default          | Meaning                                                                                                                                                                                                                                                                                                      |
| -------------------- | ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `target`             | `"~"`            | Target of home sources. `--target` overrides it. A symlink in the path must pass the [trust rule](security.md#trust-rule) for symlinked ancestors, else exit 2.                                                                                                                                              |
| `root_target`        | `"/"`            | Target of `rustowroot/` sources. `--root-target` overrides it. The same check as for `target` applies.                                                                                                                                                                                                       |
| `cache_dir`          | `".rustowcache"` | Cache directory. A relative path starts at the repository. An in-repository cache belongs to the repository owner: another user (normally root) uses `<state_dir>/cache` instead, and rustow prints a notice.                                                                                                |
| `state_dir`          | none             | State directory. Default: `$XDG_STATE_HOME/rustow`, else `~/.local/state/rustow`.                                                                                                                                                                                                                            |
| `create_directories` | `true`           | Create missing parent directories. Their mode is 0755, or 0700 in `~/.ssh` and `~/.gnupg` and for encrypted home sources. The umask does not change it.                                                                                                                                                      |
| `fold_directories`   | `true`           | Fold plain directories into one symlink. Never a directory directly under the home target or under `~/.local`. See below.                                                                                                                                                                                    |
| `mode`               | `"symlink"`      | `"symlink"` or `"copy"`. With `"copy"`, `apply` makes no new symlink, except for a template with `meta.type = "link"`. See [copy mode](#copy-mode).                                                                                                                                                          |
| `on_conflict`        | `"skip"`         | `"skip"` or `"ask"`: what a deploy command does with a conflict when you give no conflict option. `"ask"` [asks on a terminal](cli.md#ask-about-each-conflict) and skips without one. Other values are not valid here: this file is in Git, and they would replace files on each machine without a question. |

### Copy mode

With `mode = "copy"`, you add files one by one, as with chezmoi. `apply` deploys only:

- the registered copies: `rustow file add <path>` or `[[files]]`,
- the templates, as copies. A `[[template_rules]]` entry can set their metadata. A template with `meta.type = "link"` in its [meta block](templates.md#meta-block) deploys as a link,
- the registered links. `rustow link <path>` makes a link and registers it in the state file.

`apply` skips each other plain or encrypted home file. It prints no warning for it, and `status` shows no row for it.

- `rustow link <path>` links and registers each plain file below the path. A directory can [fold](#folding). A file that you put in the directory later is not registered: run `rustow link <path>` again. (Through a folded directory link, you see the new file at once.)
- `rustow link` without a path makes no new link. It deploys only the registered links.
- `rustow unlink <path>` removes the link and its registration. Then `apply` does not link the file again.
- `rustow file add <path>` makes a linked file a copy. It replaces the link registration: a file has one registration, a copy or a link. `apply` replaces rustow's link with the copy.
- `rustow link <path>` of a registered copy exits 2: "'<path>' is registered as a copy; run `rustow file remove <path>` first to link it".
- `rustow enc <path>` moves the registration to the encrypted name. A registered link then deploys as decrypt+link.
- A path argument that names only files that are not linked exits 2, for example `rustow apply .vimrc`.

The state file is per machine and per user. On a new machine, run `rustow link <path>` and `rustow file add <path>` again, move the registrations with `rustow state export` and `rustow state import`, or list the copies in `[[files]]`. When you change `mode` from `"symlink"` to `"copy"`, the links that rustow made before are not registered. `apply` does not change them, and `status` does not show them. Run `rustow link <path>` to register one, or `rustow unlink <path>` to remove it. Templates that rustow linked before become copies on the next `apply`, unless their meta block sets `meta.type = "link"`.

`rustowroot/` sources work the same in both modes.

### Cache and state directories

rustow compares `cache_dir` and `state_dir` with the repository in canonical form. So it also finds a directory inside the repository when the path goes through a symlink, for example a symlinked repository path, or a HOME behind a symlink such as `/home -> /var/home`.

- rustow never deploys a cache or state directory inside the repository.
- A cache or state directory must not be the repository or one of its parents. Inside the repository, it must not be in `rustowroot` or `.git`. Otherwise every command stops with exit 2.
- Only a `state_dir` in `rustow.toml` may be inside the repository. A state directory from `XDG_STATE_HOME` (or `~/.local/state`) inside the repository stops every command with exit 2: a run with another `XDG_STATE_HOME` would see its files as sources.
- A configured in-repository `cache_dir` or `state_dir` may hold only rustow's names: `rendered/`, `decrypted/`, `edit/`, `backups/`, `cache/`, `<repo-id>.json`, `<repo-id>.lock`, `<repo-id>.pending` and temporary files that start with `.rustow-tmp-`. Any other name stops every command with exit 2. Thus `cache_dir = ".config"` cannot hide your `.config` sources.
- The built-in `.rustowcache` is exempt from that content rule. It is reserved by name, so a file such as `.DS_Store` in it does no harm.
- A symlink or a non-directory above an in-repository cache or state directory stops every command with exit 3.

### Folding

rustow uses one symlink for the shallowest home directory when all these conditions are true:

- The directory is not directly under the home target, and not directly under `~/.local`. `~/.config/nvim` and `~/.local/share/fonts` can fold. `~/.config`, `~/.ssh`, `~/.gnupg`, `~/.local`, `~/.local/share`, `~/.local/state` and `~/.local/bin` never fold. Other directories below them can (see the warning below).
- The repository directory holds only ordinary link sources, and each of them may fold: its [`[[file_rules]]`](#file_rules) value, or `fold_directories` when no rule covers it, is `true`.
- It holds no reserved directory, such as `.git` or an in-repository `cache_dir` or `state_dir`. This is also true for a configured directory that does not exist yet.
- No destination collision is on the directory or below it.
- No source below it has a [`destination`](#destination), and no `destination` is below it.
- The destination directory does not exist, or it is a symlink to this repository directory. rustow adopts such a symlink without a state record when its text is what rustow writes: `status` shows UNMANAGED and `apply` records it. A symlink in other text, such as an absolute path, becomes rustow's link text. This covers a lost state file, `state import` on a new machine and a fold that GNU Stow made. rustow never adopts a symlink where it never folds, for example a GNU Stow fold of `~/.config`. Each file below it is a conflict: "~/.config is a symlink into the repository that rustow does not manage and never folds; replace it with a real directory".
- For a new fold, the run selects every source below the directory. A selective run (a path argument, or a command such as `rustow link`) folds a new directory only then. It keeps an existing fold.

rustow never folds in `rustowroot/`.

Why these never fold: on a new machine, `~/.ssh`, `~/.gnupg`, `~/.config` or `~/.local/share` often does not exist yet. A fold there would make ssh, GnuPG, keyrings, shell history and every program that writes to `~/.config` write private files into the repository. The same risk applies to any folded directory: a program that writes a new file into it writes into the repository. The rule protects only the directories named above. Other directories can still fold on a new machine, for example `~/.config/gh` (`gh auth login` writes its token to `hosts.yml`) or `~/.config/Code`. Use `[[file_rules]]` with `fold_directories = false` for each directory that programs write to.

A recorded folded link that no longer qualifies becomes a real directory. This happens when you add a template, a copy or an encrypted file, or when you turn folding off. A file under the directory that is not a source also stops the fold from qualifying, for example an ignored file that a program wrote through the folded link into the repository. But rustow does not unfold while such a file is there, because it would disappear from the destination. Then the folded link is a conflict, "cannot unfold the folded directory: F is not a source and would disappear from view; move it out of the repository, or make it a source (remove its ignore rule)", and the command exits with 3. Do one of the two. F is the first such file.

rustow unfolds only when the same run deploys every source below the directory again. A partial run cannot unfold: a command that deploys only some modes, a path argument, or an item below the directory that is in conflict or fails. Then the folded link is a conflict, "cannot unfold the folded directory: X would not be deployed again; run `rustow apply <dir>`". Each item below it is a conflict too: "the folded directory D cannot be unfolded yet". The command exits with 3. Run `rustow apply <dir>` to unfold.

If you replace rustow's folded link yourself (with a directory or your own symlink), rustow treats it as yours: it plans the files below it against what is there, with the normal conflict rules, and `unlink` forgets the old record. When `apply` folds a directory, it drops the records of the files below it: the link replaces them.

`unlink` of a file inside a folded directory matches nothing. Unlink the directory.

## `[templates]`

| Key         | Default       | Meaning                                                                       |
| ----------- | ------------- | ----------------------------------------------------------------------------- |
| `extension` | `".tmpl"`     | Template suffix. It must start with `.`. It must not end in `.age` or `.gpg`. |
| `engine`    | `"minijinja"` | Only `"minijinja"` is valid.                                                  |

## `[encryption]`

See [encryption](encryption.md).

| Key                           | Meaning                                                         |
| ----------------------------- | --------------------------------------------------------------- |
| `backend`                     | Default backend for `rustow enc`: `"age"` (default) or `"gpg"`. |
| `recipients`                  | age public keys (`age1...`).                                    |
| `identity_files`              | age identity files.                                             |
| `[encryption.gpg] recipients` | Full GnuPG key fingerprints.                                    |
| `[encryption.gpg] homedir`    | GnuPG home directory.                                           |

## `[vars]`

Free-form values. Templates read them as `vars.<name>`. Tables and lists are allowed. A matching [`[[global_rules]]`](#global_rules) entry can change them for some hosts, and the [local file](#local-file) for one machine.

## `[[files]]`

```toml
[[files]]
source = ".config/example/settings.json"

[[files]]
source = "rustowroot/etc/example/app.conf"
mode = "0640"
owner = "root"
group = "root"
```

Registers a source for copy deployment on every machine. You write this list by hand. `rustow file add` does not write it: it registers the source in the state file of one machine. `rustow file remove` removes an entry from both. See [file management](file-management.md#state-or-rustowtoml). A system file under `rustowroot/` that is not a template must be registered in one of them. See [system files](system-files.md).

An entry can set `mode`, `owner` and `group`, with the same values and checks as a [`[[template_rules]]`](#template_rules) entry. All three are optional. Without `mode`, a new copy gets the mode of the source (0600 for an encrypted source), and an update keeps the mode of the destination. A new system file (`rustowroot/`) gets the mode of the source without write access for the group and others. Without `owner` or `group`, the copy belongs to the user who writes it, and an update keeps the owner and group of a file that root, you or the configured `owner` owns. A file that another user owns gives its owner, group and mode to nothing: the update gets `owner`, `group` and `mode` from the entry, else the metadata of a new file. A system file of a service account therefore needs `owner` (and `group`) in its entry, or its next change makes it `root:root` with the mode of the source. A new system file gets the group of the user who writes it, also in a setgid directory. A `rustow file add` registration sets no metadata. When `[[files]]` lists the source too, the entry wins. An entry can also set a [`destination`](#destination).

## `[[template_rules]]`

```toml
[[template_rules]]
source = "rustowroot/etc/example/example.conf.tmpl"
mode = "0644"
owner = "root"
group = "root"
```

A rule sets the metadata of a template and makes it deploy as a copy. Set at least one of `mode`, `owner`, `group` and [`destination`](#destination). A rule with only `destination` sets no metadata, and the template stays a symlink. To give several templates the same metadata, list them in `sources` instead of `source`:

```toml
[[template_rules]]
sources = [".ssh/config.tmpl", ".netrc.tmpl"]
mode = "0600"
```

Set `source` or `sources` in each entry, not both. `sources` must not be empty. One entry with `sources` is the same as one entry for each source. A source in two entries is a configuration error (exit 2). A system template under `rustowroot/` deploys as a copy also without a rule.

- `mode` is a string of 3 or 4 octal digits, for example `"0600"` or `"644"`. Only the digits 0–7 are allowed, with no sign or space. The maximum is `0777`. rustow rejects setuid, setgid and sticky bits. The mode must include owner read (`0400`), because rustow reads the deployed file to find changes. Any other mode is a configuration error (exit 2).
- `owner` and `group` are a name or a numeric id. An unknown name is an error. `rustow check` reports it as a problem. The largest id is 4294967294: `chown` takes 4294967295 as "no change", so it is a configuration error (exit 2).

A rule on a file that is not a template skips that file with a warning. A registered source or a rule source must exist. It must not be ignored, reserved or a directory. Otherwise rustow skips the entry with a warning, for example "warning: gone.json: rustow.toml [[files]] entry does not exist (remove the entry, e.g. with `rustow file remove`)". A template in `[[files]]` is skipped too.

## `[[file_rules]]`

```toml
[[file_rules]]
source = ".config/nvim"          # a directory: every source below it
fold_directories = false

[[file_rules]]
source = ".config/a/b.txt"       # one file
fold_directories = false
```

A rule controls [folding](#folding) for symlinked files. `source` is a file or a directory. Set `fold_directories`, a [`destination`](#destination), or both. Two rules with the same `source` are a configuration error (exit 2).

To give several paths the same value, list them in `sources` instead of `source`, as in [`[[template_rules]]`](#template_rules):

```toml
[[file_rules]]
sources = [".config/gh", ".config/Code", ".config/nvim"]
fold_directories = false
```

Each home link source gets the value of the rule on its own path or on its nearest parent directory. With no rule, it gets `defaults.fold_directories`. A directory can fold only when every link source below it has the value `true`.

| Repository                                        | Rules                                             | Result                                                                        |
| ------------------------------------------------- | ------------------------------------------------- | ----------------------------------------------------------------------------- |
| `.config/a/b.txt`, `.config/a/c/b.txt`            | `.config/a/b.txt` = false                         | `.config/a` does not fold. `b.txt` gets its own symlink. `.config/a/c` folds. |
| `.config/nvim/init.lua`, `.config/nvim/lua/x.lua` | `.config/nvim` = false                            | Nothing at or below `.config/nvim` folds. Each file gets its own symlink.     |
| same                                              | `.config/nvim` = false, `.config/nvim/lua` = true | `.config/nvim/lua` folds. `init.lua` gets its own symlink.                    |

With `fold_directories = false`, a rule with `true` lets a directory fold. A directory directly under the home target or under `~/.local` never folds, whatever the rules say.

A rule that stops an existing fold unfolds it, with the rules above. A directory that an unfold has made real keeps per-file links; it does not fold again.

An entry that cannot apply gives a warning, and rustow ignores the entry. This happens when the source does not exist, is ignored or reserved, is under `rustowroot/`, or is a file that is not a plain symlinked file (a template, a copy or an encrypted file). Example: "warning: gone: rustow.toml [[file_rules]] entry does not exist (remove the entry)". The warning shows on stderr, in the JSON `warnings` array and in `rustow check`. `status` shows no row for it. A directory rule that covers templates or copies is valid; the rule has no effect on them.

## `destination`

A `[[files]]`, `[[template_rules]]` or `[[file_rules]]` entry can set `destination`. A template can also set it in its [meta block](templates.md#meta-block), as `meta.destination`, with the same rules. Use it to keep a file in one place in the repository and deploy it to another place:

```toml
[[file_rules]]                     # a symlink
source = "scripts/backup.sh"
destination = ".local/bin/backup"

[[files]]                          # a copy
source = "shared/app.conf"
destination = ".config/app/app.conf"
mode = "0600"

[[template_rules]]                 # a template; without metadata it stays a symlink
source = "templates/gitconfig.tmpl"
destination = ".gitconfig"
```

- `destination` is the full path of the deployed file, relative to the target of the source's scope. For a home source, the base is the home target (`~`). For a source under `rustowroot/`, the base is the root target (`/`): `source = "rustowroot/shared/app.conf"` with `destination = "etc/app.conf"` deploys to `/etc/app.conf`. A destination cannot change the scope.
- rustow keeps the name that you write. It does not remove the `.tmpl`, `.age` or `.gpg` suffix from it.
- Use `destination` only with `source`. With `sources`, it is a configuration error (exit 2).
- An absolute path, `..`, or a component that starts with `.rustow-tmp-` is a configuration error (exit 2).
- Set the destination of a source in one entry only. A destination for the same source in two entries is a configuration error (exit 2). A template with a destination in its meta block and in `rustow.toml` is skipped with a warning, and `rustow check` reports it as a problem.
- `destination` names one file. On a `[[file_rules]]` directory, rustow ignores it with a warning: "rustow.toml [[file_rules]] entry is a directory, not a file".
- In `[[file_rules]]`, `destination` alone is enough. `fold_directories` is then optional. In `[[template_rules]]`, `destination` alone is enough too, and the template stays a symlink. Add `mode`, `owner` or `group` to make it a copy.
- Two sources with one destination are a collision, as without `destination`: both items are conflicts (exit 3), and `check` reports it.
- A source with `destination` never [folds](#folding). A directory that a destination is below never folds either: the fold would write the file into the repository. An existing fold there becomes a real directory, with the rules for an unfold.
- When you change a destination, the old one is ORPHANED. `apply` keeps it. `rustow undeploy orphaned <source>` removes it and keeps the new one.

## `[[global_rules]]`

```toml
[vars]
user = "alice"
uid = 1000

[vars.git]
name = "Alice"
email = "alice@home.example"

[[global_rules]]
os = "macos"
vars = { uid = 501 }
ignore = [".config/foot/"]

[[global_rules]]
hostname = "work"
vars = { user = "asmith", git = { email = "asmith@work.example" } }
ignore = ["/.gitconfig"]
```

A rule changes `[vars]` and the ignore rules on some hosts only.

- **Conditions:** `os`, `arch`, `family`, `hostname`, `username`, `distro` and `class`. They have the same values as the [template variables](templates.md#variables). Each value is an exact string. A rule matches when all its conditions are true. A rule must have at least one condition.
- **`vars`:** a table. A matching rule merges it over `[vars]`. Tables merge key by key. Any other value replaces the old value. Keys that the rule does not set keep their value. When two matching rules set the same key, the lower rule in the file wins. In the example, on the host `work`, `vars.git.name` stays `"Alice"` and `vars.git.email` becomes `"asmith@work.example"`.
- **`ignore`:** a list of patterns in [ignore](ignore.md) syntax. A matching rule adds them to `.rustowignore`. Each rule works alone: a `!` pattern in a rule cannot re-include a path that `.rustowignore` or another rule ignores. rustow checks the patterns of every rule, also of rules that do not match this host. All rules together may have at most 10000 patterns; more is a configuration error (exit 2).

A path that a matching rule ignores is not for this host:

- rustow does not deploy it and prints no warning. A `[[files]]`, `[[template_rules]]` or `[[file_rules]]` entry for it gives no warning either.
- `status --ignored` shows it as IGNORED.
- A path argument that names it exits 2: "'.gitconfig' is ignored by [[global_rules]] #2 (hostname == "work")".
- If it was deployed before, `status` shows it as UNWANTED, for example "UNWANTED ~/.gitconfig <- .gitconfig (link): ignored by [[global_rules]] #2 (hostname == "work"); `rustow apply` removes it". `rustow apply` removes the destination and its record, as `rustow undeploy` does. A destination that changed since rustow deployed it stays, and `apply` reports a conflict. When the rule stops matching, `apply` deploys it again. When another source now deploys to the same path, for example with a [`destination`](#destination), it is not UNWANTED: `apply` deploys that source there.

A rule without conditions, an unknown key or a bad pattern is a configuration error (exit 2). The message names the rule by its number in the file, from 1. It never shows a `vars` value.

## Local file

`<repo>/rustow.local.toml` holds the values of one machine. It is optional, and it must not be in Git. `rustow init` adds it to `.gitignore` and `.rustowignore`. You create the file yourself.

```toml
class = "work"

[vars.git]
email = "alice@work.example"
```

| Key      | Default | Meaning                                                                                                                                                            |
| -------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `class`  | `""`    | A name for this kind of machine, one string. It is the [template variable](templates.md#variables) `class` and a condition of [`[[global_rules]]`](#global_rules). |
| `[vars]` | none    | Variables of this machine.                                                                                                                                         |

rustow merges the variables in this order: `[vars]` in `rustow.toml`, then each matching `[[global_rules]]` entry, then `[vars]` in the local file. Tables merge key by key. For any other value, the last one wins.

- The file needs no `version`. An unknown key is a configuration error. The rules for `rustow.toml` at the top of this page apply: a regular file or a symlink to one, the size limit, and errors without values. The messages start with `rustow.local.toml:`.
- rustow never deploys the file. No pattern, path argument or `import` changes that. If the file is a symlink to another file in the repository, this protects only the symlink: add the other file to `.gitignore` and `.rustowignore` yourself.
- When the file exists and `.gitignore` in the repository does not exclude it, rustow prints: "note: Git does not ignore rustow.local.toml; run `rustow init` to add it to .gitignore".
- The file can change system files. It must pass the [trust rule](security.md#trust-rule), as `rustow.toml` must.

`rustow doctor` shows the class, the distribution and whether the file exists. It never shows the variables.

## Deployment modes

| Mode         | Label         | Source                                   |
| ------------ | ------------- | ---------------------------------------- |
| Link         | link          | Ordinary home file                       |
| FileCopy     | copy          | Registered (`file add` or `[[files]]`)   |
| DecryptLink  | decrypt+link  | `.age` or `.gpg` home file               |
| DecryptCopy  | decrypt+copy  | Registered encrypted file                |
| TemplateLink | template+link | Home template without rule               |
| TemplateCopy | template+copy | Template with a rule, or system template |

A system file under `rustowroot/` never deploys as a link. An ordinary or encrypted system file that is not in `[[files]]` does not deploy: rustow skips it with a warning. See [system files](system-files.md).

In [copy mode](#copy-mode), a home template is template+copy, unless its meta block sets `meta.type = "link"`. A Link or DecryptLink source deploys only when `rustow link <path>` registered it.

Encrypted templates (`name.tmpl.age`) also work. There is exactly one outer `.age` or `.gpg`. rustow skips nested names such as `x.age.gpg` with a warning. The destination name drops the encryption suffix, then the template extension.

The state file and mode selection use these labels. Output names the decrypt step and the backend of an encrypted source: `decrypt(age)+link`, `decrypt(gpg)+copy`, `decrypt(gpg)+template+link`. Plans (text and JSON), `status`, `undeploy`, `template list` and `file list` show these labels.

Two sources that map to one destination collide, for example `x`, `x.age` and `x.tmpl`. A destination below another destination collides too. On a case-insensitive target filesystem, names that differ only in case collide. rustow tests each target for this. A root target of `/` always counts as case-sensitive (known limit).
