//! Notification XML image extraction, traversal-safe path joining, and soft square/circle masking
//! (`native/src/system/NotificationImages.cpp:37-169`).

use std::path::{Component, Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;

/// Candidate `<image>` reference parsed from a toast XML payload (`NotificationImages.cpp:21-25`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastImageSource {
    pub src: String,
    /// `appLogoOverride` = 3, `hero` = 2, inline = 1.
    pub rank: u8,
    pub circle_crop: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToastImages {
    pub primary: Option<ToastImageSource>,
    pub artwork: Option<ToastImageSource>,
}

/// URI classification matching `NotificationImages.cpp:87-132`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageUriKind {
    Http,
    FileUrl,
    MsAppx { relative: String },
    MsAppData { state_folder: &'static str, relative: String },
    LocalDrivePath,
    Unsupported,
}

fn extract_image_from_attrs<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
    base_uri: &str,
) -> Option<ToastImageSource> {
    let mut src = String::new();
    let mut placement = String::new();
    let mut circle_crop = false;
    for attr in attrs {
        match attr.key.as_ref() {
            b"src" => src = attr.unescape_value().ok()?.into_owned(),
            b"placement" => placement = attr.unescape_value().ok()?.into_owned(),
            b"hint-crop" => circle_crop = attr.value.as_ref() == b"circle",
            _ => {}
        }
    }
    if src.is_empty() {
        return None;
    }
    let resolved_src = if src.contains(':') || base_uri.is_empty() {
        src
    } else {
        format!("{base_uri}{src}")
    };
    let rank = match placement.as_str() {
        "appLogoOverride" => 3,
        "hero" => 2,
        _ => 1,
    };
    Some(ToastImageSource {
        src: resolved_src,
        rank,
        circle_crop,
    })
}

/// Maximum toast XML payload allowed when scanning `<image>` tags (`NotificationActivation.cpp:85`).
pub const MAX_IMAGE_XML_BYTES: usize = 524_288;

/// Selects the highest-priority primary icon (`appLogoOverride` > `hero` > inline) and secondary artwork
/// (`hero` / inline) from notification XML (`NotificationImages.cpp:37-67`).
pub fn find_toast_images(xml: &str) -> ToastImages {
    let mut out = ToastImages::default();
    if xml.is_empty() || xml.len() > MAX_IMAGE_XML_BYTES || !xml.contains("<image") {
        return out;
    }

    let mut reader = Reader::from_str(xml);
    let mut base_uri = String::new();

    loop {
        let evt = reader.read_event();
        match evt {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"visual" | b"binding" => {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"baseUri"
                            && let Ok(val) = attr.unescape_value()
                            && !val.is_empty()
                        {
                            base_uri = val.into_owned();
                        }
                    }
                }
                b"image" => {
                    if let Some(candidate) = extract_image_from_attrs(e.attributes().flatten(), &base_uri) {
                        if candidate.rank < 3
                            && out.artwork.as_ref().is_none_or(|a| candidate.rank > a.rank)
                        {
                            out.artwork = Some(ToastImageSource {
                                circle_crop: false,
                                ..candidate.clone()
                            });
                        }
                        if out.primary.as_ref().is_none_or(|p| candidate.rank > p.rank) {
                            out.primary = Some(candidate);
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    out
}

/// Safely joins `relative` under `folder`, rejecting `..`, drive prefixes, rooted segments,
/// and symlink/junction escapes (`NotificationImages.cpp:72-76`).
pub fn safe_within(folder: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.len() > 2048 || relative.contains("..") {
        return None;
    }
    let normalized = relative.replace('/', "\\");
    let rel_path = Path::new(&normalized);
    if rel_path.is_absolute() {
        return None;
    }
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    let joined = folder.join(rel_path);
    // Walk existing path segments to reject symlinks/junctions pointing outside `folder`.
    let mut cur = folder.to_path_buf();
    for comp in rel_path.components() {
        cur.push(comp.as_os_str());
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return None;
        }
    }
    if folder.exists() && joined.exists() {
        // Fail closed: if either side cannot be canonicalized, refuse the path.
        let (Ok(canon_root), Ok(canon_target)) =
            (std::fs::canonicalize(folder), std::fs::canonicalize(&joined))
        else {
            return None;
        };
        if !canon_target.starts_with(&canon_root) {
            return None;
        }
    }
    Some(joined)
}

/// Classifies an image URI string safely (`NotificationImages.cpp:87-132`).
pub fn classify_image_uri(src: &str) -> ImageUriKind {
    if src.len() > 4096 {
        return ImageUriKind::Unsupported;
    }
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        ImageUriKind::Http
    } else if lower.starts_with("file:") {
        ImageUriKind::FileUrl
    } else if let Some(rest) = lower.strip_prefix("ms-appx:///") {
        let _ = rest;
        ImageUriKind::MsAppx {
            relative: src[11..].to_owned(),
        }
    } else if let Some(rest_lower) = lower.strip_prefix("ms-appdata:///") {
        let rest = &src[14..];
        let states = [
            ("local/", "LocalState"),
            ("roaming/", "RoamingState"),
            ("temp/", "TempState"),
            ("localcache/", "LocalCache"),
        ];
        for (prefix, state_folder) in states {
            if rest_lower.starts_with(prefix) {
                return ImageUriKind::MsAppData {
                    state_folder,
                    relative: rest[prefix.len()..].to_owned(),
                };
            }
        }
        ImageUriKind::Unsupported
    } else {
        let bytes = src.as_bytes();
        if bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            ImageUriKind::LocalDrivePath
        } else {
            ImageUriKind::Unsupported
        }
    }
}

/// Applies a soft true-circle (`circle = true`) or G2 continuous-curvature squircle (`circle = false`)
/// alpha mask to a premultiplied `size x size` BGRA pixel buffer using rounded premultiply
/// (§1.2, `NotificationImages.cpp:158-169`).
pub fn apply_rounded_mask_bgra(pixels: &mut [u8], size: u32, circle: bool) {
    let expected = (size as usize).saturating_mul(size as usize).saturating_mul(4);
    if size == 0 || pixels.len() < expected {
        return;
    }
    let half = size as f32 * 0.5;
    let radius = if circle { half } else { size as f32 * 0.22 };
    // G2 exponent: `2.0` is an exact circle; `2.45` yields continuous G2 squircle corners for square tiles.
    let p_exp: f32 = if circle { 2.0 } else { 2.45 };
    let inset = half - radius;
    for y in 0..size {
        for x in 0..size {
            let dx = ((x as f32 + 0.5 - half).abs() - inset).max(0.0);
            let dy = ((y as f32 + 0.5 - half).abs() - inset).max(0.0);
            let dist = if circle {
                (dx * dx + dy * dy).sqrt()
            } else if radius > 0.0 {
                let u = (dx / radius).powf(p_exp) + (dy / radius).powf(p_exp);
                radius * u.powf(1.0 / p_exp)
            } else {
                0.0
            };
            let cover = (radius - dist + 0.5).clamp(0.0, 1.0);
            if cover < 1.0 {
                let offset = ((y as usize) * (size as usize) + (x as usize)) * 4;
                for c in 0..4 {
                    pixels[offset + c] = ((f32::from(pixels[offset + c]) * cover) + 0.5) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_app_logo_override_and_rejects_traversal() {
        let xml = r#"
<toast>
  <visual baseUri="ms-appx:///Assets/">
    <binding template="ToastGeneric">
      <image src="inline.png" />
      <image placement="hero" src="hero.png" />
      <image placement="appLogoOverride" hint-crop="circle" src="avatar.png" />
    </binding>
  </visual>
</toast>"#;
        let images = find_toast_images(xml);
        let primary = images.primary.expect("primary");
        assert_eq!(primary.src, "ms-appx:///Assets/avatar.png");
        assert_eq!(primary.rank, 3);
        assert!(primary.circle_crop);

        let artwork = images.artwork.expect("hero artwork");
        assert_eq!(artwork.src, "ms-appx:///Assets/hero.png");
        assert_eq!(artwork.rank, 2);

        let root = Path::new("C:\\Packages\\Demo\\LocalState");
        assert_eq!(
            safe_within(root, "cache/icon.png"),
            Some(PathBuf::from("C:\\Packages\\Demo\\LocalState\\cache\\icon.png"))
        );
        assert!(safe_within(root, "../secret.txt").is_none());
        assert!(safe_within(root, "\\Windows\\System32\\cmd.exe").is_none());
        assert!(safe_within(root, "C:\\abs.png").is_none());
    }

    #[test]
    fn classifies_uris_and_soft_masks_corners() {
        assert_eq!(
            classify_image_uri("ms-appdata:///LocalCache/Phone/app.png"),
            ImageUriKind::MsAppData {
                state_folder: "LocalCache",
                relative: "Phone/app.png".to_owned(),
            }
        );

        let size = 16u32;
        let mut pixels = vec![255u8; (size * size * 4) as usize];
        apply_rounded_mask_bgra(&mut pixels, size, true);
        // Corner pixel (0, 0) outside circle must be masked down to 0, center stays opaque.
        assert_eq!(pixels[3], 0);
        let center_alpha = ((8 * size + 8) * 4 + 3) as usize;
        assert_eq!(pixels[center_alpha], 255);
    }
}
