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
         Method: for each person, use web search to find their Wikipedia or \
         Wikimedia Commons page (the actor who plays them), and take the direct URL \
         of the article's lead image — it is served from upload.wikimedia.org (a URL \
         like https://upload.wikimedia.org/wikipedia/commons/thumb/.../File.jpg/800px-File.jpg \
         or https://upload.wikimedia.org/wikipedia/en/...jpg). Only upload.wikimedia.org \
         URLs work: other hosts (Fandom, IMDb, studios) block downloads. Choose the \
         lead image of the article about the actor. Do not invent URLs; if there is \
         no such image, use \"\".\n\n\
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

/// Where the face probably is: a square in image pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub x: u32,
    pub y: u32,
    pub side: u32,
}

/// Locate the face with a skin-tone heuristic: the largest cluster of
/// skin-coloured pixels in the upper part of the picture, framed with
/// headroom above so a circle mask keeps the whole head. Falls back to an
/// upper-centre crop when no skin is found.
pub fn locate_face(img: &image::DynamicImage) -> Face {
    let (w, h) = (img.width(), img.height());
    // Analyse on a small grid.
    let gw = 48u32;
    let gh = (gw * h / w).clamp(16, 96);
    let small = img
        .resize_exact(gw, gh, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut skin = vec![false; (gw * gh) as usize];
    let mut skin_count = 0usize;
    for y in 0..gh {
        for x in 0..gw {
            let [r, g, b] = small.get_pixel(x, y).0;
            if is_skin(r, g, b) {
                skin[(y * gw + x) as usize] = true;
                skin_count += 1;
            }
        }
    }
    let side_min = (w.min(h) as f32 * 0.3) as u32;
    if skin_count * 100 < (gw * gh) as usize {
        // No usable skin: upper-centre crop.
        let side = w.min(h).max(side_min);
        return Face {
            x: w.saturating_sub(side) / 2,
            y: (h as f32 * 0.05) as u32,
            side,
        };
    }
    // Largest 4-connected component (union-find on the grid).
    let n = (gw * gh) as usize;
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut Vec<usize>, i: usize) -> usize {
        let mut i = i;
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let idx = |x: u32, y: u32| (y * gw + x) as usize;
    for y in 0..gh {
        for x in 0..gw {
            let i = idx(x, y);
            if !skin[i] {
                continue;
            }
            if x + 1 < gw && skin[i + 1] {
                let a = find(&mut parent, i);
                let b = find(&mut parent, i + 1);
                if a != b {
                    parent[a] = b;
                }
            }
            if y + 1 < gh && skin[i + gw as usize] {
                let a = find(&mut parent, i);
                let b = find(&mut parent, i + gw as usize);
                if a != b {
                    parent[a] = b;
                }
            }
        }
    }
    // Score components: size, weighted toward the upper part of the picture.
    let mut size = vec![0usize; n];
    let mut sumx = vec![0f32; n];
    let mut sumy = vec![0f32; n];
    for y in 0..gh {
        for x in 0..gw {
            let i = idx(x, y);
            if skin[i] {
                let r = find(&mut parent, i);
                size[r] += 1;
                sumx[r] += x as f32;
                sumy[r] += y as f32;
            }
        }
    }
    let mut best: Option<(f32, usize)> = None;
    for r in 0..n {
        if size[r] == 0 {
            continue;
        }
        let cy = sumy[r] / size[r] as f32;
        let score = size[r] as f32 * (1.0 - 0.6 * (cy / gh as f32));
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, r));
        }
    }
    let (_, r) = best.expect("skin_count > 0 implies a component");
    // Bounding box of the winning component (grid units).
    let (mut minx, mut maxx, mut miny, mut maxy) = (gw, 0u32, gh, 0u32);
    for y in 0..gh {
        for x in 0..gw {
            let i = idx(x, y);
            if skin[i] && find(&mut parent, i) == r {
                minx = minx.min(x);
                maxx = maxx.max(x);
                miny = miny.min(y);
                maxy = maxy.max(y);
            }
        }
    }
    let sx = w as f32 / gw as f32;
    let sy = h as f32 / gh as f32;
    let bw = (maxx - minx + 1) as f32 * sx;
    let bh = (maxy - miny + 1) as f32 * sy;
    let cx = (minx as f32 + (maxx - minx + 1) as f32 / 2.0) * sx;
    let cy = (miny as f32 + (maxy - miny + 1) as f32 / 2.0) * sy;
    // The skin blob is the face; the head is taller (hair) and we want air around it.
    let side = (bw.max(bh) * 1.9).max(side_min as f32).min(w.min(h) as f32) as u32;
    // Face centre sits a little below the square's centre so the hair fits.
    let x = (cx - side as f32 / 2.0).clamp(0.0, (w - side) as f32) as u32;
    let y = (cy - side as f32 * 0.58).clamp(0.0, (h - side) as f32) as u32;
    Face { x, y, side }
}

/// Skin tone in RGB: roughly 0.3 ≤ r ≥ g ≥ b, warm, not too dark or bright.
fn is_skin(r: u8, g: u8, b: u8) -> bool {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    r > 40
        && r < 250
        && r > g
        && g > b - 8
        && (r - b) > 10
        && (r - b) < 110
        && (r as f32 / g.max(1) as f32) < 2.0
        && (g as f32 / b.max(1) as f32) < 2.2
}

/// Decode, crop around the face and resize to 128×128 PNG.
pub fn make_avatar(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| Error::Teams(format!("not a readable image: {e}")))?;
    let f = locate_face(&img);
    let square = img.crop_imm(f.x, f.y, f.side, f.side).resize_to_fill(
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
pub fn raw_dir() -> PathBuf {
    dir().join("raw")
}

pub fn raw_path_for(agent: &str) -> PathBuf {
    raw_dir().join(format!("{agent}.img"))
}

pub fn install(agent: &str, url: &str) -> Result<()> {
    let bytes = fetch(url)?;
    let png = make_avatar(&bytes)?;
    std::fs::create_dir_all(dir())?;
    std::fs::create_dir_all(raw_dir())?;
    std::fs::write(raw_path_for(agent), &bytes)?;
    std::fs::write(path_for(agent), png)?;
    Ok(())
}

/// Re-crop a stored original (after a cropping improvement, say).
pub fn recrop(agent: &str) -> Result<()> {
    let bytes = std::fs::read(raw_path_for(agent))
        .map_err(|e| Error::Teams(format!("{agent}: no original stored ({e})")))?;
    let png = make_avatar(&bytes)?;
    std::fs::write(path_for(agent), png)?;
    Ok(())
}

/// Re-crop every stored original. Returns (done, failed).
pub fn recrop_all() -> (usize, Vec<String>) {
    let Ok(rd) = std::fs::read_dir(raw_dir()) else {
        return (0, Vec::new());
    };
    let mut done = 0;
    let mut failed = Vec::new();
    for e in rd.flatten() {
        let stem = e
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        match recrop(&stem) {
            Ok(()) => done += 1,
            Err(err) => failed.push(format!("{stem}: {err}")),
        }
    }
    (done, failed)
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
    fn finds_a_face_in_a_synthetic_portrait() {
        // 300×400: grey background, a skin-coloured "face" blob at (150,120).
        let img = image::RgbImage::from_fn(300, 400, |x, y| {
            let dx = (x as i32 - 150).abs();
            let dy = (y as i32 - 120).abs();
            if dx * dx + dy * dy < 40 * 40 {
                image::Rgb([224, 172, 140])
            } else {
                image::Rgb([90, 95, 100])
            }
        });
        let img = image::DynamicImage::ImageRgb8(img);
        let f = locate_face(&img);
        assert!(
            (140..=200).contains(&f.side),
            "face ~50% of the square: {}",
            f.side
        );
        assert!(
            (f.x as i32 - (150 - f.side as i32 / 2)).abs() < 25,
            "x={}",
            f.x
        );
        assert!(f.y < 60, "face sits below the centre: y={}", f.y);
        // The face centre must be inside the square, in the upper half.
        let cy = f.y as i32 + (f.side as f32 * 0.58) as i32;
        assert!((cy - 120).abs() < 30, "cy={cy}");
    }

    #[test]
    fn falls_back_without_skin() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            200,
            300,
            image::Rgb([20, 40, 200]),
        ));
        let f = locate_face(&img);
        assert_eq!((f.side, f.x), (200, 0));
    }

    #[test]
    fn rejects_non_images() {
        assert!(
            make_avatar(b"not an image at all, just text to exceed the minimum length").is_err()
        );
    }
}
