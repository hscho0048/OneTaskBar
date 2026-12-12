//! AppxManifest `<Square44x44Logo>` parser using `quick-xml` and safe unplated targetsize selector
//! (`native/src/shell/PackageLogo.cpp:50-142`).

use std::path::{Component, Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;

pub const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
pub const PREFERRED_LOGO_SIZE: i32 = 160;

/// Extracts the `Square44x44Logo` attribute for `application_id` from raw `AppxManifest.xml`
/// using `quick-xml` (`PackageLogo.cpp:98-112`, replacing ad-hoc substring scanning).
pub fn parse_app_square44_logo(manifest_xml: &str, application_id: &str) -> Option<String> {
    let mut reader = Reader::from_str(manifest_xml);
    let mut in_target_app = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                if local.as_ref() == b"Application" {
                    in_target_app = e.attributes().flatten().any(|a| {
                        a.key.as_ref() == b"Id"
                            && a.unescape_value()
                                .is_ok_and(|v| v.eq_ignore_ascii_case(application_id))
                    });
                } else if in_target_app && local.as_ref() == b"VisualElements" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"Square44x44Logo"
                            && let Ok(val) = attr.unescape_value()
                        {
                            return Some(val.into_owned());
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                let local = e.local_name();
                if in_target_app && local.as_ref() == b"VisualElements" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"Square44x44Logo"
                            && let Ok(val) = attr.unescape_value()
                        {
                            return Some(val.into_owned());
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == b"Application" {
                    in_target_app = false;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

/// Parses `.targetsize-<N>` or `_targetsize-<N>` from a PNG filename (`PackageLogo.cpp:69-80`).
pub fn extract_target_size(file_name: &str) -> Option<i32> {
    let lower = file_name.to_ascii_lowercase();
    let idx = lower.find("targetsize-")?;
    if idx > 0 {
        let prev = lower.as_bytes()[idx - 1];
        if prev != b'.' && prev != b'_' {
            return None;
        }
    }
    let digits: String = lower[idx + 11..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    let end_idx = idx + 11 + digits.len();
    if let Some(&next) = lower.as_bytes().get(end_idx)
        && next != b'.'
        && next != b'_'
    {
        return None;
    }
    digits.parse().ok()
}

/// Resolves the best `*altform-unplated*.png` asset under `package_root` matching `AppxManifest.xml`,
/// preventing `..` escapes (`PackageLogo.cpp:86-142`).
pub fn resolve_unplated_logo_in_dir(
    package_root: &Path,
    application_id: &str,
) -> Option<PathBuf> {
    let manifest_path = package_root.join("AppxManifest.xml");
    let meta = std::fs::metadata(&manifest_path).ok()?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let xml = std::fs::read_to_string(&manifest_path).ok()?;
    let rel_logo = parse_app_square44_logo(&xml, application_id)?;
    if rel_logo.is_empty() || rel_logo.contains(':') || rel_logo.contains("..") {
        return None;
    }

    let normalized = rel_logo.replace('/', "\\");
    let rel_path = Path::new(&normalized);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }

    let canon_root = std::fs::canonicalize(package_root).ok()?;
    let joined = canon_root.join(rel_path);
    let folder = joined.parent()?;
    if std::fs::symlink_metadata(folder)
        .ok()
        .is_some_and(|m| m.file_type().is_symlink())
    {
        return None;
    }
    let canon_folder = std::fs::canonicalize(folder).ok()?;
    if !canon_folder.starts_with(&canon_root) {
        return None;
    }
    let stem = joined.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let prefix = format!("{stem}.");

    let mut best: Option<(i32, String, PathBuf)> = None;
    for entry in std::fs::read_dir(&canon_folder).ok()?.take(256) {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().ok().is_some_and(|ft| ft.is_symlink()) {
            continue;
        }
        let path = entry.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
            continue;
        }
        let Ok(canon_asset) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon_asset.starts_with(&canon_root) {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let lower = file_name.to_ascii_lowercase();
        if !lower.starts_with(&prefix) || !lower.contains("altform-unplated") {
            continue;
        }
        let Some(pixels) = extract_target_size(&file_name) else {
            continue;
        };
        let rank = if pixels >= PREFERRED_LOGO_SIZE {
            pixels - PREFERRED_LOGO_SIZE
        } else {
            1000 + PREFERRED_LOGO_SIZE - pixels
        };
        let take = match best.as_ref() {
            None => true,
            Some((best_rank, best_lower, _)) => {
                rank < *best_rank || (rank == *best_rank && lower < *best_lower)
            }
        };
        if take {
            best = Some((rank, lower, path));
        }
    }

    best.map(|(_, _, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_via_quick_xml_and_picks_best_unplated_targetsize() {
        let dir = tempfile::tempdir().expect("tempdir");
        let assets = dir.path().join("Assets");
        std::fs::create_dir_all(&assets).expect("assets dir");

        let manifest = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10">
  <Applications>
    <Application Id="Other">
      <uap:VisualElements Square44x44Logo="Assets\OtherLogo.png" />
    </Application>
    <Application Id="App">
      <uap:VisualElements Square44x44Logo="Assets\Square44x44Logo.png" />
    </Application>
  </Applications>
</Package>"#;
        std::fs::write(dir.path().join("AppxManifest.xml"), manifest).expect("write manifest");

        for name in [
            "Square44x44Logo.targetsize-48_altform-unplated.png",
            "Square44x44Logo.targetsize-256_altform-unplated.png",
            "Square44x44Logo.targetsize-160.png", // not unplated
        ] {
            std::fs::write(assets.join(name), b"png").expect("write png");
        }

        let found = resolve_unplated_logo_in_dir(dir.path(), "app").expect("found logo");
        assert_eq!(
            found.file_name().unwrap().to_string_lossy(),
            "Square44x44Logo.targetsize-256_altform-unplated.png"
        );
    }

    #[test]
    fn rejects_traversal_in_manifest_logo_attribute() {
        let dir = tempfile::tempdir().expect("tempdir");
        let manifest = r#"<Package><Applications><Application Id="App">
<uap:VisualElements Square44x44Logo="..\secret\Logo.png" />
</Application></Applications></Package>"#;
        std::fs::write(dir.path().join("AppxManifest.xml"), manifest).expect("write manifest");
        assert!(resolve_unplated_logo_in_dir(dir.path(), "App").is_none());
    }
}
