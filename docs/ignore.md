# Ignore rules

`<repo>/.rustowignore` lists repository paths that rustow must not deploy. It uses gitignore syntax with Git semantics. An ignored directory cannot have children re-included. rustow reads at most 10000 patterns (comments and blank lines do not count), because each pattern needs memory. More is a configuration error (exit 2): ".rustowignore: N patterns; rustow reads at most 10000".

Patterns match repository paths:

| Pattern             | Matches                                    |
| ------------------- | ------------------------------------------ |
| `/rustowroot/etc/x` | The system file `/etc/x`.                  |
| `/etc/`             | The repository directory `etc/` only.      |
| `*.bak`             | Any `.bak` file, also under `rustowroot/`. |

```gitignore
# Private cache.
/.rustowcache/
# Editor backups.
*.bak
# Repository notes.
/README.md
```

To ignore paths on some hosts only, use the `ignore` list of a [`[[global_rules]]`](configuration.md#global_rules) entry.

## Built-in exclusions

rustow always excludes these. A `!` pattern or an explicit path cannot re-include them.

- `.git` at any depth.
- `.gitignore`, `rustow.toml`, `rustow.local.toml` and `.rustowignore` in the repository root.
- The `.rustowcache/` subtree.
- A cache or state directory that the configuration puts inside the repository. See [cache and state directories](configuration.md#cache-and-state-directories).
- A file named `rustowroot` in the repository root. A file `sub/rustowroot` deploys.
- Any path component that starts with `.rustow-tmp-`, at any depth. rustow names its temporary files `.rustow-tmp-XXXXXX`.

## Special files

rustow skips symlinks and FIFOs in the repository with a warning. Ignore them to remove the warning.

rustow never decrypts an ignored source.

Use `rustow status --ignored` to list ignored paths. `rustow status --ignored <path>` shows the IGNORED row of an ignored path, and of the ignored paths below a directory. Without `--ignored`, an ignored path argument is a usage error (exit 2). Use `rustow check` to validate the rules.
