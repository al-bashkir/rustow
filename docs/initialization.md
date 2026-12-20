# Initialization

`rustow init` prepares a new or existing repository. It does not deploy anything. It never runs Git.

```sh
rustow init [--dry-run]
```

## Which repository

rustow picks the repository in this order:

1. `--repo DIR`.
2. `$RUSTOW_REPO`.
3. The nearest ancestor of the current directory that has `rustow.toml` or `.rustowignore`. The old names `.rustow.toml` and `.rustowroot` also mark a repository, but every command then stops with exit 2 and asks you to rename them. Another user can put a marker in a shared directory such as `/tmp`, so each marker there, and a [local file](configuration.md#local-file), must pass the [trust rule](security.md#trust-rule): it and each directory above it are owned by root or by you, and no other user may write them. When a marker is a symlink, the directory that holds it and its owner must pass too. Otherwise every command, `init` too, stops with exit 2: "repository <dir> found from the current directory is not safe: …; pass --repo DIR or set RUSTOW_REPO". `--repo` and `RUSTOW_REPO` are your own choice: rustow does not check them.
4. The current directory, for `init` only. Every other command stops with exit 2 and asks you to run `rustow init`, pass `--repo` or set `RUSTOW_REPO`. This prevents a bare `rustow` from deploying an unrelated directory into your home.

rustow refuses `/` as repository. It refuses a target directory inside the repository.

Path arguments of commands are relative to the repository. They are never relative to the current directory. Only [`rustow import`](cli.md#import) takes normal file paths.

## What init does

- Creates a minimal `rustow.toml` with `version = 1` and `cache_dir`.
- If `rustow.toml` exists, adds only a missing `version = 1` at the top. Comments and CRLF line ends stay. rustow rejects a malformed file and other versions.
- Appends `/.rustowcache/` and `/rustow.local.toml` (the [local file](configuration.md#local-file), which init does not create) to `.gitignore` and `.rustowignore`. It also appends in-repository cache and state directories. It does this only when the rules of that file do not already exclude the path. If a later negation re-includes the path, init repairs it once.
- Escapes `\`, `*`, `?` and `[` in these entries with a backslash. For `cache_dir = "c[1]"` the entry is `/c\[1]/`.
- Handles a missing final newline and CRLF.
- Creates the cache directory with mode 0700, or tightens it to 0700.

When `rustow.toml` or `.rustowignore` is a symlink to a regular file, init changes the file that the symlink names, and the symlink stays.

init does all its checks before it writes. When a check fails, init changes nothing. If a directory, a symlink that does not name a regular file, or a symlink named `.gitignore` (Git does not read one) stands in place of one of these files, or something other than a directory is at the cache path, init stops with exit code 3. A configuration error stops it with exit code 2.

A second run writes nothing. It prints "0 changed".

Use `--dry-run` to see the changes first.
