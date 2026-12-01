//! Real avatar images: found on the web by the scout, downloaded once and
//! stored locally as 128×128 PNGs, so the UI never hotlinks and works
//! offline. Lookup is by agent name: `~/.config/pidors/teams/avatars/<agent>.png`.
//! The emoji avatar stays as the fallback when there is no photo.

use std::{io::Read, path::PathBuf};

use crate::{Result, error::Error, teams::Team};

pub const SIZE: u32 = 128;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

pub fn dir() -> PathBuf {
    crate::config::global_config_dir()
        .join("teams")
        .join("avatars")
}

pub fn path_for(agent: &str) -> PathBuf {
    dir().join(format!("{agent}.png"))
}

pub fn has(agent: &str) -> bool {
    path_for(agent).is_file()
}

/// Ask the scout for one portrait URL per person. Prefers freely licensed
/// sources (Wikimedia Commons / Wikipedia), falls back to fan wikis.
pub fn prompt(team: &Team) -> String {
    let people: Vec<String> = std::iter::once(&team.leader)
        .chain(team.members.iter())
        .map(|p| {
            let agent = Team::agent_name(p);
            let who = if p.alias.is_empty() {
                p.name.clone()
            } else {
                format!("{} (\"{}\")", p.name, p.alias)
            };
            format!("{{ \"agent\": \"{agent}\", \"who\": \"{who}\" }}")
        })
        .collect();
    format!(
        "Find a portrait image for each of these characters from \"{}\".\n\n\
         Method: for each person, use web search to find a direct link to a portrait \
         photo or official promotional headshot — the URL must point straight at an \
         image file (ending in .jpg, .jpeg, .png or .webp, or served from \
         upload.wikimedia.org). Prefer Wikimedia Commons / Wikipedia (freely \
         licensed); otherwise the character's page on a fan wiki (Fandom static \
         images at static.wikia.nocookie.net are fine). Choose a clear face shot, \
         not a group photo or logo. Verify each URL by fetching the page it comes \
         from; do not invent URLs. If you cannot find one for a person, use \"\".\n\n\
         People:\n{}\n\n\
         Output exactly one ```json fenced block and nothing after it:\n\
         ```json\n[ {{ \"agent\": \"...\", \"image_url\": \"https://...\" }} ]\n```\n\
         One entry per person, same `agent` values as given.",
        team.source.title,
        people
            .iter()
            .map(|p| format!("- {p}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// Parse the scout's answer into (agent, url) pairs; empty URLs dropped.
pub fn parse_urls(text: &str) -> Result<Vec<(String, String)>> {
    let json = crate::wizard::extract_json(text)
        .ok_or_else(|| Error::Teams("no JSON found in the scout's reply".into()))?;
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| Error::Teams(format!("bad avatar JSON: {e}")))?;
    let arr = v
        .as_array()
        .ok_or_else(|| Error::Teams("avatar JSON must be an array".into()))?;
    Ok(arr
        .iter()
        .filter_map(|e| {
            let agent = e.get("agent")?.as_str()?.trim().to_string();
            let url = e.get("image_url")?.as_str()?.trim().to_string();
            (!agent.is_empty() && url.starts_with("http")).then_some((agent, url))
        })
        .collect())
}

/// Download the image at `url`.
pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut resp = ureq::get(url)
        .header(
            "User-Agent",
            "pidors/0.4 (+https://github.com/; avatar fetcher)",
        )
        .header("Accept", "image/*")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .call()
        .map_err(|e| Error::Teams(format!("download {url}: {e}")))?;
    if resp
        .headers()
        .get("content-type")
        .is_some_and(|c| !c.to_str().unwrap_or("").starts_with("image/"))
    {
        // Some servers send octet-stream for images; only reject clear text types.
        if resp
            .headers()
            .get("content-type")
            .is_some_and(|c| c.to_str().unwrap_or("").starts_with("text/"))
        {
            return Err(Error::Teams(format!("{url} is not an image")));
        }
    }
    let mut buf = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_BYTES)
        .read_to_end(&mut buf)
        .map_err(|e| Error::Teams(format!("read {url}: {e}")))?;
    if buf.len() < 256 {
        return Err(Error::Teams(format!(
            "{url}: response too small to be an image"
        )));
    }
    Ok(buf)
}

/// Decode, center-crop to a square and resize to 128×128 PNG.
pub fn make_avatar(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| Error::Teams(format!("not a readable image: {e}")))?;
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let (x, y) = ((w - side) / 2, (h - side) / 2);
    // Bias the crop toward the upper part where faces usually are.
    let y = if h > w { (y * 2).min(h - side) } else { y };
    let square = img.crop_imm(x, y, side, side).resize_to_fill(
        SIZE,
        SIZE,
        image::imageops::FilterType::Lanczos3,
    );
    let mut out = std::io::Cursor::new(Vec::new());
    square
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| Error::Teams(format!("encode png: {e}")))?;
    Ok(out.into_inner())
}

/// Fetch, process and store the avatar for `agent`. Returns false when the
/// scout gave no URL.
pub fn install(agent: &str, url: &str) -> Result<()> {
    let bytes = fetch(url)?;
    let png = make_avatar(&bytes)?;
    std::fs::create_dir_all(dir())?;
    std::fs::write(path_for(agent), png)?;
    Ok(())
}

/// Serve an avatar file (PNG bytes) for `agent`, if present.
pub fn load(agent: &str) -> Option<Vec<u8>> {
    if agent.is_empty()
        || !agent
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return None;
    }
    std::fs::read(path_for(agent)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_url_list() {
        let t = "```json\n[{\"agent\":\"rick\",\"image_url\":\"https://x/a.jpg\"},{\"agent\":\"morty\",\"image_url\":\"\"},{\"agent\":\"jerry\",\"image_url\":\"notaurl\"}]\n```";
        assert_eq!(
            parse_urls(t).unwrap(),
            vec![("rick".to_string(), "https://x/a.jpg".to_string())]
        );
        assert!(parse_urls("nothing").is_err());
    }

    #[test]
    fn makes_a_128_square_from_any_shape() {
        // 200×80 gradient JPEG.
        let img = image::RgbImage::from_fn(200, 80, |x, y| {
            image::Rgb([(x * 255 / 200) as u8, y as u8, 128])
        });
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut jpg, image::ImageFormat::Jpeg)
            .unwrap();
        let png = make_avatar(jpg.get_ref()).unwrap();
        let back = image::load_from_memory(&png).unwrap();
        assert_eq!((back.width(), back.height()), (128, 128));
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn rejects_non_images() {
        assert!(
            make_avatar(b"not an image at all, just text to exceed the minimum length").is_err()
        );
    }
}
