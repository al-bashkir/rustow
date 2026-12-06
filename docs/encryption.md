# Encryption

rustow supports two backends. A source with the outer suffix `.age` uses age. A source with the outer suffix `.gpg` uses GnuPG. rustow never falls back to the other backend or to plaintext.

## In short

1. Make a key. For age, run `age-keygen` (see [age](#age)). For GnuPG, use a key that is in your keyring (see [GnuPG](#gnupg)).
2. Put the public part in `rustow.toml` under `[encryption]`.
3. Encrypt a file: `rustow enc .ssh/secret.conf`. This writes `.ssh/secret.conf.age`.
4. Run `rustow apply`. rustow decrypts the file into a private cache and links the destination to it.
5. To change the file later, run `rustow enc edit .ssh/secret.conf.age`.

age needs no extra program. GnuPG needs `gpg` on your machine. rustow asks for a passphrase only when standard input is a terminal or when you pass `--interactive`. Scripts and timers without a terminal never see a prompt.

## age

rustow includes age. It uses X25519 recipients.

```sh
age-keygen -o ~/.config/rustow/age/identity.txt
chmod 600 ~/.config/rustow/age/identity.txt
```

```toml
[encryption]
backend = "age"
recipients = ["age1..."]
identity_files = ["~/.config/rustow/age/identity.txt"]
```

- An identity file path is absolute or starts with `~/`.
- The identity file must be a regular file that you own. Group and others must have no access. Fix with `chmod 600`.
- The identity file must be outside the repository and the cache.
- A passphrase-protected identity file asks for its passphrase on the terminal only in an interactive run. See [Interactive and unattended runs](#interactive-and-unattended-runs).
- rustow rejects scrypt-only age files.
- rustow reads binary age files and armored age files (`age -a`, which start with `-----BEGIN AGE ENCRYPTED FILE-----`). This applies to `.age` sources and to passphrase-protected identity files. `enc` and `enc edit` write binary age files.
- A failure message tells "no configured age identity can decrypt it" apart from "not valid age ciphertext".

## GnuPG

rustow runs the installed `gpg` (GnuPG 2.2 or newer). It finds `gpg` in the absolute directories of `PATH`. It skips an empty or relative entry. You cannot configure the path. rustow needs `gpg` only when it processes a selected, non-ignored `.gpg` source.

Install GnuPG:

| System           | Command                   |
| ---------------- | ------------------------- |
| Debian, Ubuntu   | `sudo apt install gnupg`  |
| Fedora           | `sudo dnf install gnupg2` |
| Arch Linux       | `sudo pacman -S gnupg`    |
| Alpine           | `sudo apk add gnupg`      |
| macOS (Homebrew) | `brew install gnupg`      |

Run `rustow doctor` to see which `gpg` rustow finds.

- Scripts, cron and launchd: these often have a short `PATH`. Homebrew installs `gpg` in `/opt/homebrew/bin` (Apple silicon) or `/usr/local/bin` (Intel). Add that directory to `PATH` in the job.
- Pinentry for `--interactive`: `gpg-agent` starts the pinentry program, not rustow. On Linux, install the pinentry package of your system. A curses or tty pinentry uses the terminal in `GPG_TTY`. When `GPG_TTY` is not set and standard input is a terminal, rustow gives gpg that terminal. On macOS, run `brew install pinentry-mac`, add `pinentry-program /opt/homebrew/bin/pinentry-mac` (Intel: `/usr/local/bin/pinentry-mac`) to `~/.gnupg/gpg-agent.conf`, then run `gpgconf --kill gpg-agent`. rustow's `--no-options` applies to `gpg.conf` only, so `gpg-agent.conf` still has effect.

```toml
[encryption]
backend = "gpg"

[encryption.gpg]
recipients = ["0123456789ABCDEF0123456789ABCDEF01234567"]
homedir = "~/.gnupg"
```

- Recipients are full fingerprints (40 or 64 hex digits). rustow refuses names, emails and short ids.
- `homedir` is the config value, else `$GNUPGHOME`, else `~/.gnupg`. The config value is absolute or starts with `~/`; `$GNUPGHOME` must be absolute ("GNUPGHOME must be an absolute path"). You must own it. Others must not write to it. The directories above it must pass the [trust rule](security.md#trust-rule): another user who could rename one could swap the home between two gpg runs. It must be outside the repository and the cache.
- Each fingerprint must match one valid primary key with encryption capability in the local keyring. gpg picks the encryption subkey. A subkey fingerprint is refused: "<fpr> is a subkey fingerprint; configure the primary key fingerprint <primary>".
- rustow never fetches keys. It runs `gpg` with `--no-options`, so `gpg.conf` has no effect.
- rustow does not change trust. The key validity must be marginal, full or ultimate. rustow checks this before it encrypts or opens the editor. An untrusted key gives "not trusted" (exit 4).
- rustow checks the gpg status records. Symmetric-only, unprotected, truncated or mismatched ciphertext is refused.
- A locked key fails fast in an unattended run. See [Interactive and unattended runs](#interactive-and-unattended-runs).

## Interactive and unattended runs

A run is interactive when standard input is a terminal, or when you pass the global `--interactive` flag. Each other run is unattended: rustow never asks for a passphrase, so it can run from scripts and timers. To make a run in a terminal unattended, give it another standard input, for example `rustow apply </dev/null`.

- GnuPG: in an unattended run, rustow runs `gpg --batch --no-tty --pinentry-mode error`. A key that `gpg-agent` has already unlocked works. A locked key fails at once with "the secret key is locked (unlock it in gpg-agent or rerun with --interactive)". In an interactive run, a wrong passphrase fails with "bad passphrase for the secret key". A pinentry that is cancelled or cannot ask (for example, no terminal, or a window that is too small) fails with "the passphrase entry failed or was cancelled". A missing key fails with "no usable secret key for any recipient in the keyring". rustow reads these cases from the gpg status output. It adds the first line that gpg prints, after "; gpg: ".
- age: a passphrase-protected identity file fails with "could not unlock a passphrase-protected identity file (wrong passphrase, or rerun with --interactive)". In an interactive run, a wrong passphrase, or no terminal to ask on (for example, in cron), fails with "could not unlock a passphrase-protected identity file (wrong passphrase, or no terminal: --interactive asks for the passphrase on the terminal)".
- The failed item is an error. `apply`, `diff` and `enc edit` exit with 4. `status` shows ERROR. `enc` needs no private key: it writes the encrypted file and prints "not verified" with the reason.
- In an interactive run, rustow runs gpg with `--pinentry-mode ask`, so `gpg-agent` starts its pinentry. For age, rustow asks for the identity passphrase on the terminal. A signal (Ctrl-C) at that prompt ends rustow at once with 130, and nothing changed.
- The rule is the same for every command. In an unattended run, a locked key makes `enc edit` fail with exit 4 before the editor starts. The editor itself always runs on your terminal.
- Without a terminal on standard input, `--interactive` still lets `gpg-agent` start its pinentry, for example a graphical one. The age prompt needs a terminal.

```sh
rustow apply                # on a terminal: asks for the passphrase
rustow apply </dev/null     # never asks
rustow --interactive apply  # asks also when standard input is not a terminal
```

## Mixed age and GnuPG repositories

One repository can hold `.age` and `.gpg` sources together.

- The outer suffix selects the backend for deployment, `diff`, `status` and `enc edit`. rustow never tries the other backend.
- `encryption.backend` and `rustow enc --backend` (`-B`) choose only the backend for new encryption.
- Each backend has its own configuration: `recipients` and `identity_files` for age, `[encryption.gpg]` for GnuPG. Configure each backend that you use.
- rustow loads age identities and runs `gpg` only for selected, non-ignored sources of that backend. On a machine without `gpg`, ignore the `.gpg` sources, or give paths to other sources. Otherwise each `.gpg` item is an error. Under the default policy, rustow deploys the other items and exits with 4. With `--on-conflict abort`, it writes nothing.
- `x.age` and `x.gpg` deploy to the same destination `x`. This is a collision: `check` reports it, and both items are conflicts (exit 3). A plaintext `x` next to `x.age` collides too. Keep one source for each destination.

## Encrypt a file

```sh
rustow enc .ssh/secret.conf               # default backend
rustow enc --backend gpg .ssh/secret.conf
```

`enc` writes `PATH.age` or `PATH.gpg`. It does not overwrite an existing file (exit 3). It verifies the new file: it decrypts it and compares the result with the plaintext. The result is one of these:

- Verified.
- Not verified: rustow prints "not verified" and the reason, and exits with 0. The reason is "no matching private key available here", or "the identity or key is locked; run with --interactive to verify". In an interactive run, a wrong passphrase, or a passphrase entry that failed or was cancelled, gives "the identity or key could not be unlocked".
- Failed: the new file does not decrypt, or it decrypts to other bytes. rustow exits with 4 and keeps the plaintext.

It moves `[[files]]`, `[[template_rules]]` and `[[file_rules]]` entries, with their `destination`, and the `file add` and copy-mode `link` registrations in the state, to the new name. It also renames the item of a `sources` list. It keeps the comments around `source` and CRLF line endings in `rustow.toml`. It removes the plaintext only if the plaintext did not change meanwhile.

SIGINT (Ctrl-C), SIGTERM or SIGHUP while `enc` reads, encrypts or verifies the file cancels it. rustow writes nothing and exits with 4: "interrupted; PATH is not encrypted and nothing changed". After that point, a first signal does not stop `enc`: it finishes, so the plaintext keeps its name until the encrypted file is complete. A second signal exits at once with 130. Then the plaintext can stay under a reserved name `.rustow-tmp-…` in its directory, without its own name. rustow does not journal that file and never removes it, because it can be your only copy. `rustow doctor` shows it as a "temp file" warning. Look at it, then rename it back or remove it. Git does not ignore it.

`enc` prints a notice: Git history, backups and deployed files keep the old plaintext. rustow does not erase them.

`enc` keeps the plaintext, the ciphertext and the plaintext of the verification in memory at the same time: it needs about 3 times the file size. A 200 MB file needs about 650 MB.

`enc` rejects reserved paths, symlinks, missing files and already encrypted files (exit 2). It rejects empty or invalid recipients (exit 2). It has no `--dry-run`. A file named `edit` is written `./edit`.

`enc` and `enc edit` refuse a path through a symlinked parent directory (exit 2), for example: "source 'ld' is a symbolic link; rustow encrypts only files inside the repository; use the real path".

## Edit an encrypted file

```sh
rustow enc edit [--reencrypt] .ssh/secret.conf.age
```

- The backend comes from the suffix. `enc edit` never converts.
- It refuses nested suffixes such as `x.age.gpg` (exit 2, "nested encryption suffixes are not supported"). It also refuses a name that is empty after rustow removes the suffixes, such as `.age` or `.tmpl.age` (exit 2).
- It checks the recipients of the backend before it decrypts. Empty or invalid recipients give exit 2. A GPG fingerprint that is not in the keyring, or a key that is not trusted (validity unknown), revoked, expired or cannot encrypt, gives exit 4. Then the editor does not start and rustow leaves no workspace.
- rustow decrypts into `<cache>/edit/edit-XXXX/file/` as a 0600 file with the logical name. Both directories have mode 0700. The workspace `edit-XXXX` also holds a `.lock` file; the subdirectory `file` keeps it apart from your file, so any name works, also `.lock`.
- The editor is `$VISUAL`, else `$EDITOR`, else `vi`. rustow splits the command on whitespace. It does not use a shell. A program name without a `/` is looked up in the absolute directories of `PATH` only.
- `enc edit` holds the repository lock while the editor is open. Until the editor exits, another rustow command for this repository fails with "another rustow process is using this repository" (exit 4). This also applies to a timer that runs `apply`.
- If the editor fails, the ciphertext stays unchanged and rustow removes the workspace.
- SIGINT, SIGTERM or SIGHUP cancels the edit. rustow waits until the editor exits. Then it does not encrypt your edit, removes the workspace and exits with 4: "interrupted; the edit is not saved". A signal that arrives while rustow encrypts the edit also cancels it. A second signal exits at once with 130. Then the workspace stays until `rustow cache clean`.
- When rustow is killed (SIGKILL) while the editor is open, the editor goes on. Nothing holds the lock of the workspace then, so `rustow cache clean` removes the workspace, also while the editor still has the file open. Save your edit somewhere else first. rustow did not encrypt it.
- `enc edit` keeps the ciphertext, the plaintext, your edit, the new ciphertext and the plaintext of its verification in memory: a 200 MB file needs about 1 GB. When rustow cannot get the memory (for example, under a memory limit), it stops at once ("memory allocation of N bytes failed") and does not name the workspace. The workspace (with the plaintext, mode 0600) stays until `rustow cache clean`.
- After the edit, rustow verifies the new ciphertext as `enc` does. When no key here can check it, rustow writes it and prints "not verified" with the reason. For example, after you set the recipients to another person's key only, the next `enc edit` on this machine cannot decrypt the file.
- If the encryption or the verification fails after the edit (for example, the gpg run fails), rustow exits with 4. The ciphertext stays unchanged and rustow keeps your edited plaintext in the workspace. It prints the path.
- If the ciphertext changed meanwhile, rustow exits with 3. It leaves the ciphertext untouched and keeps your edited plaintext in the workspace. It prints the path. `rustow cache clean` removes stale workspaces.
- If content and recipients are unchanged, rustow does not rewrite the file.
- When rustow rewrites an armored `.age` file, the new file is binary.
- rustow finds a recipient change from the last encryption that the state file records for this ciphertext. Without such a record, GnuPG compares the key ids in the ciphertext with the configured keys, so rustow encrypts again also when you replace one key with another. age shows only the number of recipients, so rustow finds only a changed count. After you replace an age recipient, use `--reencrypt` (`-e`). `--reencrypt` always forces a rewrite.
- It never deploys.

## Deployment

- Default: decrypt into the cache and link to it (`decrypt+link`). A system file under `rustowroot/` never links: register it with `rustow file add`.
- `rustow file add x.age`: decrypt and copy (`decrypt+copy`, mode 0600).
- Encrypted templates: decrypt, then render.
- Output names the backend in the mode label: `decrypt(age)+link`, `decrypt(gpg)+copy`, `decrypt(gpg)+template+link`. Plans (text and JSON), `status`, `undeploy`, `template list` and `file list` show these labels.
- Changing between plain and encrypted retargets rustow's own link automatically.
- `--dry-run` decrypts in memory only. Missing keys make the plan incomplete (exit 4).
- While rustow decrypts a file, the ciphertext and the plaintext are in memory: a 200 MB file needs about 400 MB.
- `apply` and `diff` plan every item before they write or show one, so they keep all decrypted files in memory at the same time, also when nothing changes. The memory is the total of all decrypted files: 300 files of 4 MB need about 1.2 GB. `status` keeps only the hash of each file, so it needs memory for one file at a time.
- Ignored sources are never decrypted.
- Plaintext lifetime: a link needs a plaintext file. `apply` writes it into the cache (mode 0600), under `.rustowcache/decrypted/` or, for an encrypted template, `.rustowcache/rendered/`. A copy (`decrypt+copy`, or an encrypted `template+copy`) writes no cache entry: the plaintext goes straight to the destination. `undeploy` removes the cache entry behind each link that it removes, when the entry is unchanged. An entry that you edited through the link stays, and so does an entry after a switch to a copy. `rustow cache clean` removes each entry that no deployed link uses. An entry behind a deployed link stays as long as the link. `--backup` keeps each file that it replaces under `<state_dir>/backups/`. Such a file can be decrypted plaintext. `rustow cache clean` does not remove backups. Remove them yourself.
