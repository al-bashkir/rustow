//! GPG backend: the installed `gpg` executable, run without a shell and
//! with a fixed option set that repository configuration cannot extend.
//! Success needs both a zero exit status and the operation's success
//! records on the machine-readable status channel (`--status-file`).

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zeroize::Zeroizing;

use super::Failure;

/// A located `gpg` and the keyring it uses.
#[derive(Debug, Clone)]
pub struct Gpg {
    pub program: PathBuf,
    pub homedir: PathBuf,
    /// Allow gpg-agent to show pinentry; otherwise fail instead of prompting.
    pub interactive: bool,
}

/// What a gpg run produced.
pub struct Run {
    pub success: bool,
    pub stdout: Zeroizing<Vec<u8>>,
    pub status: Vec<String>,
    pub stderr: String,
}

/// Checks a configured fingerprint: 40 (v4) or 64 (v5/v6) hex digits.
/// Names, e-mail addresses and short key ids are ambiguous and refused.
pub fn parse_fingerprint(text: &str) -> Result<String, String> {
    let fpr: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if matches!(fpr.len(), 40 | 64) && fpr.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(fpr);
    }
    Err(format!(
        "'{text}' is not a full key fingerprint (40 or 64 hex digits); names, e-mail addresses and short key ids are refused"
    ))
}

/// Status keywords and arguments, e.g. ("DECRYPTION_INFO", ["2", "9", "0"]).
fn records(lines: &[String]) -> Vec<(&str, Vec<&str>)> {
    lines
        .iter()
        .filter_map(|l| l.strip_prefix("[GNUPG:] "))
        .map(|l| {
            let mut words = l.split_whitespace();
            (words.next().unwrap_or(""), words.collect())
        })
        .collect()
}

type Record<'a> = (&'a str, Vec<&'a str>);

fn has(recs: &[Record], keyword: &str) -> bool {
    recs.iter().any(|(w, _)| *w == keyword)
}

/// Decryption succeeded only with a zero exit status, public-key
/// encryption, integrity protection (MDC or AEAD), DECRYPTION_OKAY and
/// END_DECRYPTION, and no failure record.
pub fn check_decrypt_status(lines: &[String], exit_ok: bool) -> Result<(), Failure> {
    let recs = records(lines);
    check_public_key_data(&recs).map_err(Failure::Corrupt)?;
    check_decrypt_keys(&recs)?;
    check_integrity(&recs).map_err(Failure::Corrupt)?;
    if !(has(&recs, "BEGIN_DECRYPTION") && has(&recs, "DECRYPTION_OKAY") && has(&recs, "END_DECRYPTION")) || !exit_ok {
        return Err(Failure::Corrupt("decryption did not complete successfully".into()));
    }
    Ok(())
}

/// A usable secret key, and no failure record.
fn check_decrypt_keys(recs: &[Record]) -> Result<(), Failure> {
    if has(recs, "NO_SECKEY") && !has(recs, "DECRYPTION_OKAY") {
        return Err(missing_or_locked(unlock_error(recs)));
    }
    if has(recs, "DECRYPTION_FAILED") || has(recs, "FAILURE") || has(recs, "ERROR") {
        return Err(Failure::Corrupt("decryption failed".into()));
    }
    Ok(())
}

/// The failure of a NO_SECKEY record, from the code of `unlock_error`.
fn missing_or_locked(code: Option<u32>) -> Failure {
    match code {
        Some(BAD_PASSPHRASE) => Failure::Locked("bad passphrase for the secret key".into()),
        Some(CANCELED) => Failure::Locked("the passphrase entry failed or was cancelled".into()),
        Some(_) => Failure::Locked("the secret key is locked".into()),
        None => Failure::NoKey("no usable secret key for any recipient in the keyring".into()),
    }
}

/// gpg-agent error codes of a secret key that is here but stays locked.
const BAD_PASSPHRASE: u32 = 11;
const NO_PINENTRY: u32 = 85;
const CANCELED: u32 = 99;
/// The part of GnuPG that made an error (bits 24-30 of a code): the
/// pinentry, which was cancelled or failed (no terminal, a window too small).
const SOURCE_PINENTRY: u32 = 5;

/// The error code when gpg-agent has a secret key for a recipient but
/// could not unlock it. A locked key also gives NO_SECKEY, so only the code
/// of `ERROR pkdecrypt_failed <code>` tells it apart (its low 16 bits; the
/// high bits name the part of GnuPG). Each pinentry error counts as `CANCELED`.
fn unlock_error(recs: &[Record]) -> Option<u32> {
    recs.iter()
        .filter(|(w, args)| *w == "ERROR" && args.first() == Some(&"pkdecrypt_failed"))
        .filter_map(|(_, args)| args.get(1)?.parse::<u32>().ok())
        .map(|code| match (code >> 24) & 0x7F {
            SOURCE_PINENTRY => CANCELED,
            _ => code & 0xFFFF,
        })
        .find(|code| matches!(*code, BAD_PASSPHRASE | NO_PINENTRY | CANCELED))
}

/// The status must show public-key encrypted OpenPGP data. Each refusal
/// names what gpg actually reported.
fn check_public_key_data(recs: &[Record]) -> Result<(), String> {
    if recs.is_empty() {
        return Err("gpg gave no status output; the gpg run failed".into());
    }
    if has(recs, "NODATA") {
        return Err("not OpenPGP data (empty, damaged or another format)".into());
    }
    if has(recs, "NEED_PASSPHRASE_SYM") {
        return Err("not public-key encrypted OpenPGP data (symmetric-only ciphertext is not supported)".into());
    }
    if !has(recs, "ENC_TO") {
        return Err("not public-key encrypted OpenPGP data (no recipient key ids)".into());
    }
    Ok(())
}

/// The DECRYPTION_INFO record must show MDC or AEAD protection.
fn check_integrity(recs: &[Record]) -> Result<(), String> {
    let protected = recs.iter().find(|(w, _)| *w == "DECRYPTION_INFO").map(|(_, args)| {
        let mdc = args.first().is_some_and(|m| *m != "0");
        let aead = args.get(2).is_some_and(|a| *a != "0");
        mdc || aead
    });
    match protected {
        None => Err("integrity protection could not be confirmed".into()),
        Some(false) => Err("message is not integrity protected; refused".into()),
        Some(true) => Ok(()),
    }
}

/// Encryption succeeded only with a zero exit status, END_ENCRYPTION, and
/// no invalid-recipient or failure record.
pub fn check_encrypt_status(lines: &[String], exit_ok: bool) -> Result<(), String> {
    let recs = records(lines);
    check_recipients(&recs)?;
    if has(&recs, "FAILURE") || has(&recs, "ERROR") || !has(&recs, "END_ENCRYPTION") || !exit_ok {
        return Err("gpg encryption did not complete successfully".into());
    }
    Ok(())
}

/// Fails on the first INV_RECP record, naming the recipient and the reason.
fn check_recipients(recs: &[Record]) -> Result<(), String> {
    match recs.iter().find(|(w, _)| *w == "INV_RECP") {
        Some((_, args)) => Err(format!(
            "recipient {} rejected: {}",
            args.get(1).unwrap_or(&"?"),
            inv_recp_reason(args.first().copied().unwrap_or("0"))
        )),
        None => Ok(()),
    }
}

/// Text for an INV_RECP reason code.
fn inv_recp_reason(code: &str) -> &'static str {
    match code {
        "1" => "not found",
        "2" => "ambiguous",
        "4" => "key revoked",
        "5" => "key expired",
        "10" => "key not trusted (rustow never overrides GPG trust; certify or trust the key in your keyring)",
        "13" => "key disabled",
        _ => "no usable encryption key",
    }
}

impl Gpg {
    /// Options for every run; nothing here comes from the repository.
    pub fn base_args(&self, status_file: &Path) -> Vec<OsString> {
        let pinentry = if self.interactive { "ask" } else { "error" };
        let mut args: Vec<OsString> = vec!["--no-options".into(), "--homedir".into(), self.homedir.clone().into()];
        args.extend(["--batch", "--no-tty", "--quiet", "--status-file"].map(OsString::from));
        args.push(status_file.into());
        args.extend(
            [
                "--disable-dirmngr",
                "--no-auto-key-retrieve",
                "--auto-key-locate",
                "local",
                "--no-default-recipient",
                "--no-encrypt-to",
                "--pinentry-mode",
                pinentry,
            ]
            .map(OsString::from),
        );
        args
    }

    /// Runs gpg with `args`, feeding `input` on stdin. Output, diagnostics
    /// and the status file are drained without deadlock.
    fn run(&self, args: &[&str], input: &[u8]) -> Result<Run, String> {
        let dir = tempfile::Builder::new()
            .prefix("rustow-gpg-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|e| format!("gpg status directory: {e}"))?;
        let status_file = dir.path().join("status");
        let mut cmd = Command::new(&self.program);
        // gpg tells the agent its terminal from GPG_TTY, else from its stdin,
        // which is a pipe here. A curses or tty pinentry needs that terminal.
        if std::env::var_os("GPG_TTY").is_none()
            && let Ok(tty) = nix::unistd::ttyname(std::io::stdin())
        {
            cmd.env("GPG_TTY", tty);
        }
        let mut child = cmd
            .args(self.base_args(&status_file))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", self.program.display()))?;
        let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("gpg pipes are unavailable".into());
        };
        // Scoped threads borrow `input`, so the input is in memory only once.
        let (read, out, stderr) = std::thread::scope(|s| {
            s.spawn(move || {
                // A write error means gpg stopped reading; its status says why.
                let _ = stdin.write_all(input);
            });
            let diagnostics = s.spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                text
            });
            let mut out = Zeroizing::new(Vec::new());
            let read = stdout.read_to_end(&mut out);
            (read, out, diagnostics.join().unwrap_or_default())
        });
        let status = child.wait().map_err(|e| format!("wait for gpg: {e}"))?;
        read.map_err(|e| format!("read gpg output: {e}"))?;
        let status_lines = std::fs::read_to_string(&status_file)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        Ok(Run {
            success: status.success(),
            stdout: out,
            status: status_lines,
            stderr,
        })
    }

    /// Decrypts and fully verifies before returning plaintext.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let run = self.run(&["--decrypt"], ciphertext).map_err(Failure::Corrupt)?;
        check_decrypt_status(&run.status, run.success).map_err(|f| self.explain(f, &run))?;
        Ok(run.stdout)
    }

    /// Binary OpenPGP to every fingerprint; GPG trust rules apply.
    pub fn encrypt(&self, plaintext: &[u8], fingerprints: &[String]) -> Result<Vec<u8>, String> {
        let mut args = vec!["--encrypt"];
        for f in fingerprints {
            args.extend(["--recipient", f.as_str()]);
        }
        let run = self.run(&args, plaintext)?;
        check_encrypt_status(&run.status, run.success).map_err(|e| e + &detail(&run))?;
        Ok(run.stdout.to_vec())
    }

    /// Confirms a fingerprint names exactly one valid primary key in the
    /// local keyring with encryption capability. GPG then picks the newest
    /// valid encryption subkey of that key. Returns the key ids that can encrypt.
    pub fn resolve(&self, fingerprint: &str) -> Result<Vec<String>, String> {
        let run = self.run(&["--with-colons", "--list-keys", "--", fingerprint], b"")?;
        let text = String::from_utf8_lossy(&run.stdout);
        let keys = primary_keys(&text);
        let found: Vec<_> = keys.iter().filter(|k| k.2 == fingerprint).collect();
        let [(validity, caps, _)] = found.as_slice() else {
            return Err(self.unmatched(fingerprint, &keys));
        };
        match validity.as_str() {
            "r" => return Err(format!("key {fingerprint} is revoked")),
            "e" => return Err(format!("key {fingerprint} is expired")),
            "i" | "n" => return Err(format!("key {fingerprint} is invalid")),
            // gpg's batch encryption accepts only marginal, full or ultimate validity.
            "" | "-" | "o" | "q" => {
                return Err(format!(
                    "key {fingerprint} is not trusted (validity unknown); rustow never changes trust: \
                     certify the key or set its owner trust in GPG"
                ));
            }
            _ => {}
        }
        if !caps.contains('E') || caps.contains('D') {
            return Err(format!("key {fingerprint} has no usable encryption subkey"));
        }
        Ok(encryption_ids(&text))
    }

    /// Why `fingerprint` names no primary key. gpg lists a key by its
    /// primary or subkey fingerprint, so one listed key with another
    /// primary fingerprint means a subkey fingerprint.
    fn unmatched(&self, fingerprint: &str, keys: &[(String, String, String)]) -> String {
        match keys {
            [(_, _, primary)] if primary != fingerprint => {
                format!("{fingerprint} is a subkey fingerprint; configure the primary key fingerprint {primary}")
            }
            _ => format!(
                "key {fingerprint} is not in the keyring {} (rustow never fetches keys)",
                self.homedir.display()
            ),
        }
    }

    /// Key ids of the recipients (ENC_TO records), read without decrypting.
    pub fn recipient_ids(&self, ciphertext: &[u8]) -> Option<Vec<String>> {
        let run = self.run(&["--list-only", "--decrypt"], ciphertext).ok()?;
        let recs = records(&run.status);
        let ids = recs
            .iter()
            .filter(|(w, _)| *w == "ENC_TO")
            .filter_map(|(_, args)| args.first());
        Some(ids.map(|id| id.to_ascii_uppercase()).collect())
    }

    /// Adds how to unlock a locked key in an unattended run, and gpg's first diagnostic.
    fn explain(&self, failure: Failure, run: &Run) -> Failure {
        let hint = match failure {
            Failure::Locked(_) if !self.interactive => " (unlock it in gpg-agent or rerun with --interactive)",
            _ => "",
        };
        failure.map(|e| format!("{e}{hint}{}", detail(run)))
    }
}

/// The first line that gpg wrote to stderr, as "; gpg: <line>".
fn detail(run: &Run) -> String {
    run.stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| format!("; gpg: {}", l.strip_prefix("gpg: ").unwrap_or(l)))
        .unwrap_or_default()
}

/// (validity, capabilities, fingerprint) of each primary key in `--with-colons` output.
fn primary_keys(colons: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut pending: Option<(String, String)> = None;
    for line in colons.lines() {
        let f: Vec<&str> = line.split(':').collect();
        match f.first().copied() {
            Some("pub") => {
                pending = Some((
                    f.get(1).unwrap_or(&"").to_string(),
                    f.get(11).unwrap_or(&"").to_string(),
                ))
            }
            Some("fpr") => {
                if let Some((validity, caps)) = pending.take() {
                    out.push((validity, caps, f.get(9).unwrap_or(&"").to_ascii_uppercase()));
                }
            }
            _ => {}
        }
    }
    out
}

/// Key ids of the primary keys and subkeys in `--with-colons` output that
/// can encrypt now: usage `e`, and not revoked, expired or invalid.
fn encryption_ids(colons: &str) -> Vec<String> {
    colons
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .filter(|f| matches!(f.first(), Some(&("pub" | "sub"))))
        .filter(|f| f.get(11).is_some_and(|usage| usage.contains('e')))
        .filter(|f| !matches!(f.get(1), Some(&("r" | "e" | "i"))))
        .filter_map(|f| f.get(4).map(|id| id.to_ascii_uppercase()))
        .collect()
}

/// A GPG home must be an existing directory of the current user that
/// others cannot write, outside the repository and cache. rustow passes this
/// path to each gpg run of a command: no other user may rename a directory
/// above it, so the directories above it must pass the trust rule.
pub fn check_homedir(home: &Path, forbidden: &[&Path]) -> Result<(), String> {
    let shown = home.display();
    let meta = std::fs::metadata(home).map_err(|e| format!("GPG home {shown}: {e}"))?;
    let real = home.canonicalize().map_err(|e| format!("GPG home {shown}: {e}"))?;
    if forbidden.iter().any(|d| real.starts_with(d)) {
        return Err(format!(
            "GPG home {shown} is inside the repository or cache; keep keyrings outside"
        ));
    }
    let me = nix::unistd::geteuid().as_raw();
    if !meta.is_dir() || meta.uid() != me || meta.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "GPG home {shown} must be your own directory, not writable by others (chmod 700)"
        ));
    }
    crate::fsops::trust_cache(home, me).map_err(|why| format!("GPG home {shown}: {why}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    const GOOD: &str = "[GNUPG:] ENC_TO D6566C2BE3C65A95 18 0\n[GNUPG:] DECRYPTION_KEY 85 70 u\n\
        [GNUPG:] BEGIN_DECRYPTION\n[GNUPG:] DECRYPTION_INFO 2 9 0\n[GNUPG:] PLAINTEXT 62 0\n\
        [GNUPG:] DECRYPTION_OKAY\n[GNUPG:] GOODMDC\n[GNUPG:] END_DECRYPTION";

    #[test]
    fn good_decrypt_status_passes() {
        assert!(check_decrypt_status(&lines(GOOD), true).is_ok());
        let aead = GOOD.replace("DECRYPTION_INFO 2 9 0", "DECRYPTION_INFO 0 9 2");
        assert!(check_decrypt_status(&lines(&aead), true).is_ok());
    }

    #[test]
    fn decrypt_status_needs_exit_status_too() {
        assert!(check_decrypt_status(&lines(GOOD), false).is_err());
    }

    #[test]
    fn decrypt_status_rejects_missing_okay_or_end() {
        assert!(check_decrypt_status(&lines(&GOOD.replace("[GNUPG:] DECRYPTION_OKAY\n", "")), true).is_err());
        assert!(check_decrypt_status(&lines(&GOOD.replace("\n[GNUPG:] END_DECRYPTION", "")), true).is_err());
    }

    #[test]
    fn decrypt_status_rejects_missing_integrity_protection() {
        let e = check_decrypt_status(
            &lines(&GOOD.replace("DECRYPTION_INFO 2 9 0", "DECRYPTION_INFO 0 9 0")),
            true,
        );
        assert!(e.unwrap_err().message().contains("integrity"));
        let none = GOOD.replace("[GNUPG:] DECRYPTION_INFO 2 9 0\n", "");
        assert!(
            check_decrypt_status(&lines(&none), true)
                .unwrap_err()
                .message()
                .contains("integrity")
        );
    }

    #[test]
    fn decrypt_status_rejects_symmetric_and_failures() {
        let sym = "[GNUPG:] NEED_PASSPHRASE_SYM 9 3 10\n[GNUPG:] BEGIN_DECRYPTION\n[GNUPG:] DECRYPTION_INFO 2 9 0\n\
            [GNUPG:] DECRYPTION_OKAY\n[GNUPG:] END_DECRYPTION";
        assert!(
            check_decrypt_status(&lines(sym), true)
                .unwrap_err()
                .message()
                .contains("public-key")
        );
        let failed = format!("{GOOD}\n[GNUPG:] DECRYPTION_FAILED");
        assert!(check_decrypt_status(&lines(&failed), true).is_err());
    }

    /// Status records of gpg 2.4 for a key that is missing, locked without
    /// a pinentry, given a bad passphrase, or whose pinentry was cancelled,
    /// timed out or had a window too small: the ERROR code tells them apart.
    #[test]
    fn decrypt_status_tells_a_locked_key_from_a_missing_one() {
        let status = |code: &str| {
            lines(&format!(
                "[GNUPG:] ENC_TO 5CEEF7B599FFEAA0 18 0\n[GNUPG:] NO_SECKEY 5CEEF7B599FFEAA0\n\
                 [GNUPG:] ERROR pkdecrypt_failed {code}\n[GNUPG:] BEGIN_DECRYPTION\n\
                 [GNUPG:] DECRYPTION_FAILED\n[GNUPG:] END_DECRYPTION\n[GNUPG:] FAILURE gpg-exit 33554433"
            ))
        };
        let missing = check_decrypt_status(&status("33554449"), false).unwrap_err();
        assert!(
            matches!(&missing, Failure::NoKey(m) if m.contains("secret key")),
            "{missing:?}"
        );
        for (code, why) in [
            ("67108949", "the secret key is locked"),
            ("67108875", "bad passphrase for the secret key"),
            ("83886179", "the passphrase entry failed or was cancelled"),
            ("83886142", "the passphrase entry failed or was cancelled"),
            ("83886381", "the passphrase entry failed or was cancelled"),
            ("67108963", "the passphrase entry failed or was cancelled"),
        ] {
            let e = check_decrypt_status(&status(code), false).unwrap_err();
            assert_eq!(e, Failure::Locked(why.into()), "{code}");
        }
    }

    #[test]
    fn decrypt_status_names_missing_status_and_non_openpgp_data() {
        let none = check_decrypt_status(&[], false).unwrap_err();
        assert!(
            matches!(&none, Failure::Corrupt(m) if m.contains("no status") && !m.contains("symmetric")),
            "{none:?}"
        );
        let junk = "[GNUPG:] NODATA 1\n[GNUPG:] NODATA 2\n[GNUPG:] FAILURE decrypt 4294967295";
        let junk = check_decrypt_status(&lines(junk), false).unwrap_err().message();
        assert!(
            junk.contains("not OpenPGP data") && !junk.contains("symmetric"),
            "{junk}"
        );
    }

    #[test]
    fn misleading_status_lines_are_ignored() {
        // Only lines with the exact "[GNUPG:] " prefix count.
        let fake = "DECRYPTION_OKAY\n[GNUPG:]DECRYPTION_OKAY\n x [GNUPG:] END_DECRYPTION";
        assert!(check_decrypt_status(&lines(fake), true).is_err());
    }

    #[test]
    fn encrypt_status_cases() {
        let ok = "[GNUPG:] KEY_CONSIDERED F 0\n[GNUPG:] BEGIN_ENCRYPTION 2 9\n[GNUPG:] END_ENCRYPTION";
        assert!(check_encrypt_status(&lines(ok), true).is_ok());
        assert!(check_encrypt_status(&lines(ok), false).is_err());
        let untrusted = "[GNUPG:] INV_RECP 10 ABCDEF\n[GNUPG:] FAILURE encrypt 53";
        assert!(
            check_encrypt_status(&lines(untrusted), false)
                .unwrap_err()
                .contains("not trusted")
        );
        assert!(check_encrypt_status(&lines("[GNUPG:] BEGIN_ENCRYPTION 2 9"), true).is_err());
        let e = check_encrypt_status(&lines(untrusted), false).unwrap_err();
        assert!(e.starts_with("recipient ABCDEF rejected: key not trusted"), "{e}");
        for extra in ["[GNUPG:] FAILURE encrypt 1", "[GNUPG:] ERROR keylist 1"] {
            assert!(
                check_encrypt_status(&lines(&format!("{ok}\n{extra}")), true).is_err(),
                "{extra}"
            );
        }
    }

    #[test]
    fn decrypt_status_rejects_one_failure_or_error_record() {
        for extra in ["[GNUPG:] FAILURE decrypt 1", "[GNUPG:] ERROR keylist 1"] {
            let e = check_decrypt_status(&lines(&format!("{GOOD}\n{extra}")), true).unwrap_err();
            assert_eq!(e, Failure::Corrupt("decryption failed".into()), "{extra}");
        }
    }

    #[test]
    fn encryption_ids_skip_signing_and_unusable_keys() {
        let colons = "pub:u:255:22:AAAA000000000001:1::::::scESC::\n\
            fpr:::::::::0000000000000000000000000000AAAA000000000001:\n\
            sub:u:255:18:bbbb000000000002:1::::::e::\n\
            sub:r:255:18:CCCC000000000003:1::::::e::\n\
            sub:e:255:18:DDDD000000000004:1::::::e::\n\
            sub:u:255:22:EEEE000000000005:1::::::s::\n\
            pub:u:1:1:FFFF000000000006:1::::::escESC::";
        assert_eq!(encryption_ids(colons), ["BBBB000000000002", "FFFF000000000006"]);
    }

    #[test]
    fn fingerprint_rules() {
        let v4 = "70724AA6092233B04A3002C3F3E77E27DD87359D";
        assert_eq!(parse_fingerprint(v4).unwrap(), v4);
        assert_eq!(
            parse_fingerprint("7072 4aa6 0922 33b0 4a30  02c3 f3e7 7e27 dd87 359d").unwrap(),
            v4
        );
        assert_eq!(parse_fingerprint(&"a".repeat(64)).unwrap().len(), 64);
        for bad in [
            "DD87359D",
            "F3E77E27DD87359D",
            "user@example.com",
            "0x70724AA6092233B04A3002C3F3E77E27DD87359D!",
            "",
        ] {
            assert!(parse_fingerprint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn argv_is_fixed_and_safe() {
        let gpg = Gpg {
            program: "/usr/bin/gpg".into(),
            homedir: "/h/.gnupg".into(),
            interactive: false,
        };
        let args: Vec<String> = gpg
            .base_args(Path::new("/t/status"))
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");
        for must in [
            "--no-options",
            "--batch",
            "--no-tty",
            "--disable-dirmngr",
            "--no-auto-key-retrieve",
            "--no-encrypt-to",
        ] {
            assert!(args.iter().any(|a| a == must), "{must}: {joined}");
        }
        assert!(joined.contains("--homedir /h/.gnupg"), "{joined}");
        assert!(joined.contains("--status-file /t/status"), "{joined}");
        assert!(joined.contains("--pinentry-mode error"), "{joined}");
        let interactive = Gpg {
            interactive: true,
            ..gpg
        };
        let joined = interactive
            .base_args(Path::new("/t/s"))
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined.contains("--pinentry-mode ask"), "{joined}");
    }

    /// Another user who can rename entries above the home could swap it
    /// between two gpg runs of one command.
    #[test]
    fn a_gpg_home_below_a_directory_that_others_can_write_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let base = t.path().canonicalize().unwrap();
        let mode = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        for dir in ["open", "open/gh", "private"] {
            std::fs::create_dir(base.join(dir)).unwrap();
        }
        mode(&base.join("open"), 0o777);
        mode(&base.join("open/gh"), 0o700);
        mode(&base.join("private"), 0o700);
        std::os::unix::fs::symlink(base.join("private"), base.join("open/link")).unwrap();
        let why = format!("{} is writable by others", base.join("open").display());
        for home in ["open/gh", "open/link"] {
            let e = check_homedir(&base.join(home), &[]).unwrap_err();
            assert!(e.contains(&why), "{home}: {e}");
        }
        assert!(check_homedir(&base.join("private"), &[]).is_ok());
    }
}
