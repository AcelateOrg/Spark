//! `spark build --sign ID`: signs the finished game, so Windows and macOS show who made it instead of a warning.
//!
//! The certificate stays where the system keeps it. Spark only calls the tool of the platform: `signtool` from the
//! Windows SDK, `codesign` (and `notarytool`) from Xcode, or the program in `SPARK_SIGN_COMMAND` for a signing service
//! or a hardware key with a tool of its own.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::platform::Platform;

/// Asked for an independent proof of the date, so the signature outlives the certificate.
const TIME_SERVER: &str = "http://timestamp.digicert.com";

pub(crate) struct Signing {
    /// A certificate: its thumbprint, the name it was issued to, or a `.pfx` file.
    id: String,
    /// The program and its arguments from `SPARK_SIGN_COMMAND`.
    command: Option<Vec<String>>,
    /// macOS: the keychain profile `notarytool` signs in with.
    notary: Option<String>,
}

impl Signing {
    /// `Ok(None)` when nobody asked for a signature.
    pub(crate) fn new(id: Option<String>, notary: Option<String>, platform: Platform) -> Result<Option<Self>, String> {
        let command = match std::env::var("SPARK_SIGN_COMMAND") {
            Ok(text) if id.is_some() && !text.trim().is_empty() => Some(split(&text)?),
            _ => None,
        };
        if notary.is_some() && (platform != Platform::MacOs || Platform::current() != Platform::MacOs) {
            return Err("--notarize works on macOS only".into());
        }
        let Some(id) = id else {
            return if notary.is_some() { Err("--notarize needs --sign: Apple only checks signed games".into()) } else { Ok(None) };
        };
        if command.is_none() && platform == Platform::Linux {
            return Err("--sign: Linux has no signatures for programs. Set SPARK_SIGN_COMMAND to a program of your own".into());
        }
        if command.is_none() && platform != Platform::current() {
            return Err(format!(
                "--sign: a game for {} is signed on that system. Sign it there, or set SPARK_SIGN_COMMAND to a program that can do it here",
                platform.label()
            ));
        }
        Ok(Some(Self { id, command, notary }))
    }

    /// Signs one executable or `.app`.
    pub(crate) fn sign(&self, target: &Path) -> Result<(), String> {
        if let Some(command) = &self.command {
            let file = target.to_string_lossy();
            let mut named = false;
            let mut words = command.iter().map(|word| {
                named |= word.contains("{file}");
                word.replace("{file}", &file).replace("{id}", &self.id)
            });
            let mut run = Command::new(words.next().ok_or("SPARK_SIGN_COMMAND is empty")?);
            run.args(words);
            if !named {
                run.arg(target);
            }
            return finish(run, "SPARK_SIGN_COMMAND");
        }
        if cfg!(windows) { self.windows(target) } else { self.apple(target) }
    }

    fn windows(&self, target: &Path) -> Result<(), String> {
        let tool = signtool().ok_or(
            "--sign needs signtool.exe from the Windows SDK (Visual Studio Installer, \"Windows SDK Signing Tools\"). \
             Put its folder on PATH, or set SPARK_SIGN_COMMAND",
        )?;
        let mut run = Command::new(tool);
        run.args(["sign", "/fd", "SHA256"]);
        let time = std::env::var("SPARK_SIGN_TIME_SERVER").unwrap_or_else(|_| TIME_SERVER.into());
        if !time.is_empty() {
            run.args(["/tr", &time, "/td", "SHA256"]);
        }
        let hex: String = self.id.chars().filter(|c| !c.is_whitespace() && *c != ':').collect();
        if Path::new(&self.id).is_file() {
            run.arg("/f").arg(&self.id);
            if let Ok(password) = std::env::var("SPARK_SIGN_PASSWORD") {
                run.args(["/p", &password]);
            }
        } else if hex.len() == 40 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            run.args(["/sha1", &hex]);
        } else {
            run.args(["/n", &self.id]);
        }
        run.arg(target);
        finish(run, "signtool")
    }

    fn apple(&self, target: &Path) -> Result<(), String> {
        // The scripts of a game are compiled to machine code while it runs, which a hardened program must ask for.
        let rights = target.with_extension("entitlements");
        std::fs::write(&rights, ENTITLEMENTS).map_err(|e| format!("cannot write '{}': {e}", rights.display()))?;
        let mut run = Command::new("codesign");
        run.args(["--force", "--options", "runtime", "--sign", &self.id]);
        // "-" is a signature without a certificate: there is no one to ask for the time.
        run.arg(if self.id == "-" { "--timestamp=none" } else { "--timestamp" });
        run.arg("--entitlements").arg(&rights).arg(target);
        let done = finish(run, "codesign");
        let _ = std::fs::remove_file(&rights);
        done
    }

    /// macOS: sends the packed `.app` to Apple, waits for the answer and attaches it to the `.app`.
    pub(crate) fn notarize(&self, app: &Path) -> Result<bool, String> {
        let Some(profile) = &self.notary else { return Ok(false) };
        let zip = app.with_extension("notary.zip");
        let mut pack = Command::new("ditto");
        pack.args(["-c", "-k", "--keepParent"]).arg(app).arg(&zip);
        finish(pack, "ditto")?;
        let mut send = Command::new("xcrun");
        send.args(["notarytool", "submit"]).arg(&zip).args(["--keychain-profile", profile, "--wait"]);
        let sent = finish(send, "notarytool");
        let _ = std::fs::remove_file(&zip);
        sent?;
        let mut staple = Command::new("xcrun");
        staple.args(["stapler", "staple"]).arg(app);
        finish(staple, "stapler")?;
        Ok(true)
    }
}

const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.cs.allow-jit</key><true/>
  <key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/>
  <key>com.apple.security.device.audio-input</key><true/>
</dict>
</plist>
"#;

fn finish(mut run: Command, name: &str) -> Result<(), String> {
    let out = run.output().map_err(|e| format!("cannot start {name}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    // The command line stays out of the message: it can hold a password.
    let said = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).trim().to_string());
    let said: Vec<_> = said.iter().filter(|s| !s.is_empty()).map(String::as_str).collect();
    Err(format!("{name} refused to sign the game ({}):\n{}", out.status, said.join("\n")))
}

/// Words of a command line; "quotes" keep spaces.
fn split(text: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quoted, mut open) = (Vec::new(), String::new(), false, false);
    for c in text.chars() {
        match c {
            '"' => (quoted, open) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if open {
                    words.push(std::mem::take(&mut word));
                }
                open = false;
            }
            c => {
                word.push(c);
                open = true;
            }
        }
    }
    if quoted {
        return Err("SPARK_SIGN_COMMAND: a quote is not closed".into());
    }
    if open {
        words.push(word);
    }
    Ok(words)
}

/// `signtool` on PATH, else the newest one of the installed Windows SDKs.
fn signtool() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|dir| dir.join("signtool.exe")).find(|file| file.is_file()));
    on_path.or_else(|| {
        let kits = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let version = |dir: &Path| -> Vec<u32> {
            dir.file_name().map(|n| n.to_string_lossy().split('.').filter_map(|p| p.parse().ok()).collect()).unwrap_or_default()
        };
        let mut found: Vec<PathBuf> = std::fs::read_dir(kits).ok()?.flatten().map(|e| e.path()).collect();
        found.sort_by_key(|dir| std::cmp::Reverse(version(dir)));
        found.into_iter().map(|dir| dir.join(arch).join("signtool.exe")).find(|file| file.is_file())
    })
}
