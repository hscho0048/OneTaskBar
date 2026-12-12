//! Software update release version ordering, strict offer validation, HTTPS redirect policy,
//! and TOCTOU-free handle-held SHA-256 verification before launching installer
//! (`native/src/system/SoftwareUpdate.cpp`, §6.1 / §6.3).

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};
use thiserror::Error;
use windows::Win32::Networking::WinHttp::WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub const MAX_SETUP_BYTES: u64 = 64 * 1024 * 1024;
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/Bundelldebug/OneTaskBar/releases/download/";
/// Enforced by WinHTTP transport (`WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP`).
pub const REDIRECT_POLICY: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVerRelease {
    pub version: [u32; 3],
    pub suffix: String,
}

impl SemVerRelease {
    /// Parses tags such as `"9.5.13-A1Z8"`, `"v10.0.0-A1A9-beta"`, or `"10.0.1a"`
    /// (`SoftwareUpdate.cpp:65-81`).
    pub fn parse(text: &str) -> Option<Self> {
        let s = text.strip_prefix('v').or_else(|| text.strip_prefix('V')).unwrap_or(text);
        let mut parts = [0u32; 3];
        let mut cursor = s;
        for (idx, slot) in parts.iter_mut().enumerate() {
            let digits: String = cursor.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() || digits.len() > 6 {
                return None;
            }
            *slot = digits.parse().ok()?;
            cursor = &cursor[digits.len()..];
            if idx < 2 {
                cursor = cursor.strip_prefix('.')?;
            }
        }

        let after_sep = cursor.strip_prefix([' ', '_', '-']);
        let suffix = if let Some(rest) = after_sep
            && rest.len() >= 4
            && let b = rest.as_bytes()
            && b[0].is_ascii_alphabetic()
            && b[1].is_ascii_digit()
            && b[2].is_ascii_alphabetic()
            && b[3].is_ascii_digit()
            && rest.as_bytes().get(4).is_none_or(|c| !c.is_ascii_alphanumeric())
        {
            rest[..4].to_ascii_uppercase()
        } else if let Some(ch) = cursor.chars().next()
            && ch.is_ascii_lowercase()
            && cursor[ch.len_utf8()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
        {
            ch.to_string()
        } else {
            String::new()
        };

        Some(Self {
            version: parts,
            suffix,
        })
    }

    pub fn is_newer_than(&self, other: &Self) -> bool {
        if self.version != other.version {
            return self.version > other.version;
        }
        suffix_sort_key(&self.suffix) > suffix_sort_key(&other.suffix)
    }
}

fn suffix_sort_key(suffix: &str) -> String {
    if suffix.is_empty() {
        "0".to_owned()
    } else if suffix.len() == 1 {
        format!("1{suffix}")
    } else {
        format!("2{suffix}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOffer {
    pub url: String,
    pub sha256_hex: String,
    pub size: u64,
}

impl UpdateOffer {
    /// Strict validation (`§6.3`): GitHub release download prefix, exact 64-char hex digest, `1..=64 MiB`.
    pub fn validate(&self) -> Result<(), UpdateVerifyError> {
        if !self.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
            return Err(UpdateVerifyError::UntrustedUrl);
        }
        if self.size == 0 || self.size > MAX_SETUP_BYTES {
            return Err(UpdateVerifyError::InvalidSize);
        }
        if self.sha256_hex.len() != 64 || !self.sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UpdateVerifyError::MalformedDigest);
        }
        Ok(())
    }
}

/// The setup program a GitHub release offers (`assets[]` named `OneTaskBar-Setup.exe`): its download address, size and
/// the SHA-256 GitHub computed (`digest`, "sha256:<hex>"); `None` unless it passes [`UpdateOffer::validate`].
pub fn offer_from_release(release: &serde_json::Value) -> Option<UpdateOffer> {
    let asset = release.get("assets")?.as_array()?.iter().find(|a| a.get("name").and_then(serde_json::Value::as_str) == Some("OneTaskBar-Setup.exe"))?;
    let offer = UpdateOffer {
        url: asset.get("browser_download_url")?.as_str()?.to_owned(),
        sha256_hex: asset.get("digest")?.as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase(),
        size: asset.get("size")?.as_u64()?,
    };
    offer.validate().ok().map(|()| offer)
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UpdateVerifyError {
    #[error("untrusted download URL")]
    UntrustedUrl,
    #[error("installer size is zero or exceeds 64 MiB")]
    InvalidSize,
    #[error("SHA-256 digest must be 64 hexadecimal characters")]
    MalformedDigest,
    #[error("failed to open installer with read-only sharing: {0}")]
    OpenFailed(String),
    #[error("failed reading installer: {0}")]
    ReadFailed(String),
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("SHA-256 checksum mismatch")]
    DigestMismatch,
}

pub trait InstallerLauncher {
    fn launch_verified(&self, path: &Path, verified_handle: &File) -> Result<(), String>;
}

/// Opens `path` with `FILE_SHARE_READ` (blocking concurrent writers!), verifies size + SHA-256 from that
/// open handle, and executes `launcher` **while keeping the file handle open** so nothing can replace the
/// binary between hash verification and execution (`TOCTOU` defense).
pub fn verify_and_launch_held(
    path: &Path,
    offer: &UpdateOffer,
    launcher: &dyn InstallerLauncher,
) -> Result<String, UpdateVerifyError> {
    offer.validate()?;
    verify_held(path, &offer.sha256_hex, Some(offer.size), launcher)
}

/// `--install-update <sha256>` (`Maintenance.cpp:88-100`): only the digest crosses the command line; the setup
/// program is read through the held handle up to the 64 MiB cap and started from it.
pub fn verify_digest_and_launch_held(
    path: &Path,
    sha256_hex: &str,
    launcher: &dyn InstallerLauncher,
) -> Result<String, UpdateVerifyError> {
    if sha256_hex.len() != 64 || !sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateVerifyError::MalformedDigest);
    }
    verify_held(path, sha256_hex, None, launcher)
}

fn verify_held(
    path: &Path,
    sha256_hex: &str,
    size: Option<u64>,
    launcher: &dyn InstallerLauncher,
) -> Result<String, UpdateVerifyError> {
    let limit = size.unwrap_or(MAX_SETUP_BYTES);
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
        .map_err(|e| UpdateVerifyError::OpenFailed(e.to_string()))?;

    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| UpdateVerifyError::ReadFailed(e.to_string()))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > limit {
            return Err(UpdateVerifyError::SizeMismatch {
                expected: limit,
                actual: total,
            });
        }
        hasher.update(&buf[..n]);
    }

    if let Some(expected) = size
        && total != expected
    {
        return Err(UpdateVerifyError::SizeMismatch { expected, actual: total });
    }
    if total == 0 {
        return Err(UpdateVerifyError::InvalidSize);
    }

    let digest = hasher.finalize();
    let mut actual_hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(actual_hex, "{b:02x}");
    }
    let expected_lower = sha256_hex.to_ascii_lowercase();
    if actual_hex != expected_lower {
        return Err(UpdateVerifyError::DigestMismatch);
    }

    launcher
        .launch_verified(path, &file)
        .map_err(UpdateVerifyError::OpenFailed)?;
    Ok(actual_hex)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct FakeLauncher {
        launched_while_locked: Cell<bool>,
    }

    impl InstallerLauncher for FakeLauncher {
        fn launch_verified(&self, path: &Path, _verified_handle: &File) -> Result<(), String> {
            // Confirm exclusive-write lock: another opener requesting write access MUST fail!
            let write_attempt = OpenOptions::new().write(true).open(path);
            assert!(
                write_attempt.is_err(),
                "file must stay protected against concurrent modification until launched"
            );
            self.launched_while_locked.set(true);
            Ok(())
        }
    }

    #[test]
    fn semver_ordering_matches_cpp_rules() {
        let base = SemVerRelease::parse("10.0.0").expect("base");
        let letter = SemVerRelease::parse("10.0.0a").expect("letter");
        let build = SemVerRelease::parse("v10.0.0-A1B2-beta").expect("build");
        assert!(letter.is_newer_than(&base));
        assert!(build.is_newer_than(&letter));
    }

    #[test]
    fn holds_read_share_handle_through_sha256_verify_and_launch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("OneTaskBar-Setup.exe");
        let payload = b"MZ-verified-installer-payload";
        std::fs::write(&exe, payload).expect("write installer");

        let mut hasher = Sha256::new();
        hasher.update(payload);
        let mut hex = String::new();
        for b in hasher.finalize() {
            let _ = write!(hex, "{b:02x}");
        }

        let offer = UpdateOffer {
            url: format!("{ALLOWED_DOWNLOAD_PREFIX}v10.0.2/OneTaskBar-Setup.exe"),
            sha256_hex: hex.clone(),
            size: payload.len() as u64,
        };
        let launcher = FakeLauncher {
            launched_while_locked: Cell::new(false),
        };
        let verified = verify_and_launch_held(&exe, &offer, &launcher).expect("verified launch");
        assert_eq!(verified, hex);
        assert!(launcher.launched_while_locked.get());

        // Corrupted digest & bad URL rejected cleanly.
        let bad_hash = UpdateOffer {
            sha256_hex: "0".repeat(64),
            ..offer.clone()
        };
        assert_eq!(
            verify_and_launch_held(&exe, &bad_hash, &launcher),
            Err(UpdateVerifyError::DigestMismatch)
        );
        let bad_url = UpdateOffer {
            url: "https://example.com/OneTaskBar-Setup.exe".into(),
            ..offer
        };
        assert_eq!(bad_url.validate(), Err(UpdateVerifyError::UntrustedUrl));

        let release = serde_json::json!({"assets": [
            {"name": "OneTaskBar-Portable-x64.zip", "browser_download_url": format!("{ALLOWED_DOWNLOAD_PREFIX}v1/x.zip"), "size": 5, "digest": format!("sha256:{}", "a".repeat(64))},
            {"name": "OneTaskBar-Setup.exe", "browser_download_url": format!("{ALLOWED_DOWNLOAD_PREFIX}v1/OneTaskBar-Setup.exe"), "size": 7, "digest": format!("sha256:{}", "B".repeat(64))}
        ]});
        let found = offer_from_release(&release).expect("setup asset");
        assert_eq!((found.size, found.sha256_hex.as_str()), (7, "b".repeat(64).as_str()));
        let elsewhere = serde_json::json!({"assets": [{"name": "OneTaskBar-Setup.exe", "browser_download_url": "https://example.com/OneTaskBar-Setup.exe", "size": 7, "digest": format!("sha256:{}", "b".repeat(64))}]});
        assert!(offer_from_release(&elsewhere).is_none(), "only GitHub's download address");
        assert!(offer_from_release(&serde_json::json!({"assets": []})).is_none());
    }
}
