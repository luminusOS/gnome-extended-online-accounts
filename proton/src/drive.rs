use serde::Deserialize;
use std::{
    fs,
    io::{ErrorKind, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MISSING: &str =
    "Instale o Proton Drive for Linux (pdfs e pdfs-app) para conectar esta conta.";
const UNAVAILABLE: &str =
    "O cliente do Proton Drive não respondeu. Abra o cliente e confira o chaveiro.";
const UNMOUNTED: &str =
    "A pasta do Proton Drive ainda não está montada. Abra o cliente e aguarde a montagem.";
const SIGN_IN: &str = "Entre e desbloqueie a conta no Proton Drive for Linux.";

#[derive(Deserialize)]
struct Status {
    logged_in: bool,
    user_id: Option<String>,
    username: Option<String>,
    keys: Option<String>,
    mount: Option<Mount>,
}

#[derive(Deserialize)]
struct Mount {
    mountpoint: PathBuf,
    session_expired: bool,
    root_error: Option<String>,
}

pub struct ActiveDrive {
    pub id: String,
    pub username: String,
    pub path: PathBuf,
}

fn binary(name: &str) -> Result<PathBuf, &'static str> {
    let local = std::env::home_dir().map(|dir| dir.join(".local/bin"));
    [PathBuf::from("/usr/bin"), PathBuf::from("/usr/local/bin")]
        .into_iter()
        .chain(local)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .ok_or(MISSING)
}

pub fn app_path() -> Result<PathBuf, &'static str> {
    binary("pdfs-app")
}

pub fn active() -> Result<ActiveDrive, &'static str> {
    let (mut reader, writer) = UnixStream::pair().map_err(|_| UNAVAILABLE)?;
    reader
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|_| UNAVAILABLE)?;
    let mut child = Command::new(binary("pdfs")?)
        .args(["--json", "status"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    let mut eof = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    let success = loop {
        if Instant::now() >= deadline {
            break false;
        }
        if !eof {
            match reader.read(&mut buffer) {
                Ok(0) => eof = true,
                Ok(n) if data.len() + n <= 64 * 1024 => data.extend_from_slice(&buffer[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                _ => break false,
            }
        }
        if eof {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(_) => break false,
            }
        }
    };
    if !success {
        let _ = child.kill();
        let _ = child.wait();
        return Err(UNAVAILABLE);
    }
    let mounts = fs::read_to_string("/proc/self/mountinfo").map_err(|_| UNMOUNTED)?;
    parse(&data, &mounts)
}

fn parse(data: &[u8], mounts: &str) -> Result<ActiveDrive, &'static str> {
    let status: Status = serde_json::from_slice(data).map_err(|_| UNAVAILABLE)?;
    if !status.logged_in || status.keys.as_deref() == Some("locked") {
        return Err(SIGN_IN);
    }
    let valid =
        |s: &String| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control);
    let id = status.user_id.filter(valid).ok_or(SIGN_IN)?;
    let username = status.username.filter(valid).ok_or(SIGN_IN)?;
    let mount = status.mount.ok_or(UNMOUNTED)?;
    if mount.session_expired {
        return Err(SIGN_IN);
    }
    if mount.root_error.is_some() || !mount.mountpoint.is_absolute() {
        return Err(UNMOUNTED);
    }
    if !is_mounted(&mount.mountpoint, mounts) {
        return Err(UNMOUNTED);
    }
    Ok(ActiveDrive {
        id,
        username,
        path: mount.mountpoint,
    })
}

fn is_mounted(path: &Path, mounts: &str) -> bool {
    let Some(path) = path.to_str() else {
        return false;
    };
    let encoded = path
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    mounts
        .lines()
        .rev()
        .find_map(|line| {
            let (fields, fs) = line.split_once(" - ")?;
            if fields.split_ascii_whitespace().nth(4)? != encoded {
                return None;
            }
            Some(fs.starts_with("fuse.protondrive protondrive "))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    const MOUNTS: &str = "33 22 0:9 / /home/test/Proton\\040Drive rw,nosuid - fuse.protondrive protondrive rw,user_id=1000\n";

    fn status() -> serde_json::Value {
        serde_json::json!({
            "logged_in":true, "user_id":"stable-id", "username":"me@example.invalid",
            "keys":"session", "server":null,
            "mount":{"mountpoint":"/home/test/Proton Drive","session_expired":false,"online":true,"root_error":null}
        })
    }

    #[test]
    fn validates_the_active_fuse_mount_and_stable_account() {
        let account = parse(status().to_string().as_bytes(), MOUNTS).unwrap();
        assert_eq!(account.id, "stable-id");
        assert_eq!(account.username, "me@example.invalid");
        assert_eq!(account.path, Path::new("/home/test/Proton Drive"));
    }

    #[test]
    fn refuses_local_directories_and_foreign_mounts() {
        let json = status().to_string();
        for mounts in [
            String::new(),
            MOUNTS.replace("fuse.protondrive", "ext4"),
            MOUNTS.replace("Drive", "Drive2"),
            MOUNTS.replace("protondrive", "other"),
        ] {
            assert!(parse(json.as_bytes(), &mounts).is_err());
        }
    }

    #[test]
    fn rejects_shadowed_mounts() {
        let overmount = format!("{MOUNTS}{}", MOUNTS.replace("fuse.protondrive", "tmpfs"));
        assert!(parse(status().to_string().as_bytes(), &overmount).is_err());
    }

    #[test]
    fn rejects_locked_missing_or_expired_sessions() {
        for (field, value) in [
            ("logged_in", false.into()),
            ("keys", "locked".into()),
            ("user_id", "".into()),
            ("username", "wrong\nuser".into()),
            ("mount", serde_json::Value::Null),
        ] {
            let mut json = status();
            json[field] = value;
            assert!(parse(json.to_string().as_bytes(), MOUNTS).is_err());
        }
        let mut json = status();
        json["mount"]["session_expired"] = true.into();
        assert!(parse(json.to_string().as_bytes(), MOUNTS).is_err());
    }
}
