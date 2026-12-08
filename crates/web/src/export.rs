//! Export one request and its answer as a standalone web page, and publish
//! it to GitHub Pages.
//!
//! A page is one HTML file with its styles inline. Publishing keeps a clone
//! of the user's `pidoors-pages` repository under the data directory, adds
//! the page as `<slug>/index.html`, rebuilds the index and pushes; `gh` (the
//! GitHub CLI) creates the repository and turns Pages on the first time.

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use pidoors_core::transcript::Block;
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, html};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

/// Repository that holds the published pages, under the user's account.
const REPO: &str = "pidoors-pages";

/// Messages pidoors itself posts into a session: teammates talking, not the
/// user asking.
const INTERNAL: [&str; 3] = ["[hand-off from ", "[reply from ", "[round-table "];

/// Whether a user block is something the user typed.
pub fn is_request(text: &str) -> bool {
    !INTERNAL.iter().any(|p| text.starts_with(p))
}

/// The request at `index` and everything up to the next request.
pub fn turn(blocks: &[Block], index: usize) -> Option<&[Block]> {
    match blocks.get(index)? {
        Block::User { text } if is_request(text) => {}
        _ => return None,
    }
    let len = blocks[index + 1..]
        .iter()
        .position(|b| matches!(b, Block::User { text } if is_request(text)))
        .unwrap_or(blocks.len() - index - 1);
    Some(&blocks[index..=index + len])
}

pub struct Meta<'a> {
    pub agent: &'a str,
    pub team: Option<&'a str>,
    /// Include reasoning, tool calls and teammates' replies, collapsed.
    pub steps: bool,
}

/// Page title: the first line of the request, shortened.
pub fn title(turn: &[Block]) -> String {
    let Some(Block::User { text }) = turn.first() else {
        return "Untitled".into();
    };
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Untitled")
        .trim();
    if line.chars().count() > 90 {
        format!("{}…", line.chars().take(89).collect::<String>().trim_end())
    } else {
        line.to_string()
    }
}

/// The standalone page for one turn (see [`turn`]).
pub fn render(turn: &[Block], meta: &Meta) -> String {
    let title = esc(&title(turn));
    let request = match turn.first() {
        Some(Block::User { text }) => esc(text),
        _ => String::new(),
    };
    let mut answer = String::new();
    let mut steps: Vec<String> = Vec::new();
    for b in &turn[1..] {
        match b {
            Block::Assistant { text, .. } if !text.trim().is_empty() => {
                flush_steps(&mut answer, &mut steps);
                answer.push_str(&format!("<div class=\"md\">{}</div>\n", markdown(text)));
            }
            _ if !meta.steps => {}
            Block::Thinking { text } => steps.push(format!(
                "<div class=\"step\"><span class=\"label\">Reasoning</span><pre>{}</pre></div>",
                esc(text.trim())
            )),
            Block::Tool { name, args, result, .. } => steps.push(format!(
                "<div class=\"step\"><span class=\"label\">Tool</span><code>{} {}</code><pre>{}</pre></div>",
                esc(name),
                esc(args),
                esc(&clip(result.trim(), 4000))
            )),
            Block::User { text } => {
                let (who, body) = text.split_once("] ").unwrap_or(("", text));
                steps.push(format!(
                    "<div class=\"callout\"><span class=\"label\">{}</span><div class=\"md\">{}</div></div>",
                    esc(who.trim_start_matches('[')),
                    markdown(body)
                ));
            }
            Block::Notice { text, .. } => steps.push(format!(
                "<div class=\"step\"><span class=\"label\">Note</span> {}</div>",
                esc(text)
            )),
            Block::Assistant { .. } => {}
        }
    }
    flush_steps(&mut answer, &mut steps);
    if answer.is_empty() {
        answer.push_str("<p class=\"muted\">No answer yet.</p>");
    }
    let by = match meta.team {
        Some(t) => format!("{} · {}", esc(meta.agent), esc(t)),
        None => esc(meta.agent),
    };
    PAGE.replace("{{title}}", &title)
        .replace("{{by}}", &by)
        .replace("{{date}}", &today())
        .replace("{{agent}}", &esc(meta.agent))
        .replace("{{initials}}", &esc(&initials(meta.agent)))
        .replace("{{request}}", &request)
        .replace("{{answer}}", &answer)
}

/// Two letters for the avatar circle, as the app shows them: `dr-eric` → `DE`.
fn initials(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(['-', '_', ' '])
        .filter(|p| !p.is_empty())
        .collect();
    let letters: String = match parts.as_slice() {
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
        [a] => a.chars().take(2).collect(),
        [] => "?".into(),
    };
    letters.to_uppercase()
}

fn flush_steps(out: &mut String, steps: &mut Vec<String>) {
    if steps.is_empty() {
        return;
    }
    let n = steps.len();
    out.push_str(&format!(
        "<details><summary>How it got there · {n} step{}</summary>{}</details>\n",
        if n == 1 { "" } else { "s" },
        steps.join("")
    ));
    steps.clear();
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}\n… (shortened)", s.chars().take(max).collect::<String>())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn safe(url: CowStr) -> CowStr {
    let u = url.trim().to_ascii_lowercase();
    if ["http://", "https://", "mailto:", "#"]
        .iter()
        .any(|p| u.starts_with(p))
    {
        url
    } else {
        "#".into()
    }
}

/// Markdown to HTML. Raw HTML in the text is shown as text, and links may
/// only go to web or mail addresses, so a page cannot carry a script.
fn markdown(text: &str) -> String {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events = Parser::new_ext(text, opts).map(|e| match e {
        Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: safe(dest_url),
            title,
            id,
        }),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Image {
            link_type,
            dest_url: safe(dest_url),
            title,
            id,
        }),
        e => e,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// Today's date (UTC) as `2026-12-08`.
fn today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

// ------------------------------------------------------------- publishing

#[derive(Serialize, Deserialize)]
struct Entry {
    slug: String,
    title: String,
    agent: String,
    date: String,
}

/// One publish at a time: they share a working copy.
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn pages_dir() -> PathBuf {
    pidoors_core::config::data_dir().join("pages")
}

async fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .map_err(|e| match program {
            "gh" => "Publishing needs the GitHub CLI. Install it (brew install gh) and run `gh auth login`.".to_string(),
            _ => format!("could not run {program}: {e}"),
        })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "{program} {}: {}",
            args.first().unwrap_or(&""),
            err.trim()
        ))
    }
}

fn slug(title: &str) -> String {
    let words: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let words = words
        .split('-')
        .filter(|w| !w.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let id = format!("{:05x}", nanos % 0xf_ffff);
    if words.is_empty() {
        format!("{}-{id}", today())
    } else {
        format!("{}-{words}-{id}", today())
    }
}

/// Publish `page` and return its public address.
pub async fn publish(page: &str, title: &str, agent: &str) -> Result<String, String> {
    let _one = LOCK.lock().await;
    let dir = pages_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let login = run(&dir, "gh", &["api", "user", "-q", ".login"]).await?;
    let repo = format!("{login}/{REPO}");
    let first = !dir.join(".git").exists();
    if first {
        if run(&dir, "gh", &["repo", "view", &repo]).await.is_ok() {
            let url = format!("https://github.com/{repo}.git");
            run(&dir, "git", &["clone", "-q", &url, "."]).await?;
        } else {
            run(&dir, "git", &["init", "-q", "-b", "main"]).await?;
        }
    } else {
        let _ = run(&dir, "git", &["pull", "-q", "--rebase"]).await;
    }

    let slug = slug(title);
    let folder = dir.join(&slug);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    std::fs::write(folder.join("index.html"), page).map_err(|e| e.to_string())?;

    let list = dir.join("exports.json");
    let mut entries: Vec<Entry> = std::fs::read_to_string(&list)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    entries.insert(
        0,
        Entry {
            slug: slug.clone(),
            title: title.to_string(),
            agent: agent.to_string(),
            date: today(),
        },
    );
    let json = serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())?;
    std::fs::write(&list, json).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("index.html"), index(&entries)).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(".nojekyll"), "").map_err(|e| e.to_string())?;

    run(&dir, "git", &["add", "-A"]).await?;
    run(&dir, "git", &["commit", "-q", "-m", &format!("Add {slug}")]).await?;
    if run(&dir, "git", &["remote", "get-url", "origin"])
        .await
        .is_ok()
    {
        run(&dir, "git", &["push", "-q", "origin", "HEAD"]).await?;
    } else {
        run(
            &dir,
            "gh",
            &[
                "repo",
                "create",
                &repo,
                "--public",
                "--source",
                ".",
                "--push",
                "--description",
                "Pages exported from piDoors",
            ],
        )
        .await?;
    }
    // Turn Pages on; an error here means it is on already.
    let _ = run(
        &dir,
        "gh",
        &[
            "api",
            "-X",
            "POST",
            &format!("repos/{repo}/pages"),
            "-f",
            "source[branch]=main",
            "-f",
            "source[path]=/",
        ],
    )
    .await;
    Ok(format!(
        "https://{}.github.io/{REPO}/{slug}/",
        login.to_lowercase()
    ))
}

fn index(entries: &[Entry]) -> String {
    let rows: String = entries
        .iter()
        .map(|e| {
            format!(
                "<a class=\"row\" href=\"{}/\"><span class=\"t\">{}</span><span class=\"m\">{} · {}</span></a>\n",
                esc(&e.slug),
                esc(&e.title),
                esc(&e.agent),
                esc(&e.date)
            )
        })
        .collect();
    INDEX.replace("{{rows}}", &rows)
}

const PAGE: &str = include_str!("../assets/export.html");
const INDEX: &str = include_str!("../assets/export_index.html");

#[cfg(test)]
mod tests {
    use super::*;

    fn user(t: &str) -> Block {
        Block::User { text: t.into() }
    }
    fn said(t: &str) -> Block {
        Block::Assistant {
            text: t.into(),
            streaming: false,
        }
    }

    #[test]
    fn turn_runs_to_the_next_request_and_keeps_teammate_messages() {
        let blocks = vec![
            user("first"),
            said("one"),
            user("second"),
            said("asking chase"),
            user("[reply from chase · 1/3] done"),
            said("final"),
            user("third"),
        ];
        assert_eq!(turn(&blocks, 0).unwrap().len(), 2);
        assert_eq!(turn(&blocks, 2).unwrap().len(), 4);
        assert_eq!(turn(&blocks, 6).unwrap().len(), 1);
        assert!(turn(&blocks, 1).is_none(), "an answer is not a request");
        assert!(
            turn(&blocks, 4).is_none(),
            "a teammate's reply is not a request"
        );
        assert!(turn(&blocks, 9).is_none());
    }

    #[test]
    fn page_has_request_and_answer_and_hides_steps_unless_asked() {
        let blocks = vec![
            user("What is 2+2?\nShow work"),
            Block::Thinking {
                text: "secret reasoning".into(),
            },
            said("It is **4**."),
            user("[reply from chase · 1/3] agreed"),
            said("Confirmed."),
        ];
        let plain = render(
            &blocks,
            &Meta {
                agent: "house",
                team: Some("House M.D."),
                steps: false,
            },
        );
        assert!(plain.contains("<title>What is 2+2?</title>"));
        assert!(plain.contains("Show work"));
        assert!(plain.contains("<strong>4</strong>"));
        assert!(plain.contains("Confirmed."));
        assert!(plain.contains("house · House M.D."));
        assert!(!plain.contains("secret reasoning") && !plain.contains("agreed"));
        let full = render(
            &blocks,
            &Meta {
                agent: "house",
                team: None,
                steps: true,
            },
        );
        assert!(full.contains("secret reasoning") && full.contains("agreed"));
        assert!(full.contains("reply from chase"));
    }

    #[test]
    fn page_cannot_carry_scripts() {
        let blocks = vec![
            user("<script>alert(1)</script>"),
            said("<img src=x onerror=alert(1)> [x](javascript:alert(1)) <script>bad()</script>"),
        ];
        let page = render(
            &blocks,
            &Meta {
                agent: "a",
                team: None,
                steps: true,
            },
        );
        assert!(!page.contains("<script"));
        assert!(!page.contains("<img src=x"));
        assert!(!page.contains("javascript:"));
    }

    #[test]
    fn slug_is_url_safe() {
        let s = slug("Что такое Rust? Explain: lifetimes & borrows!");
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(s.contains("rust-explain-lifetimes-borrows"));
    }
}
