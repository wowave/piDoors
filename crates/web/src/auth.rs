//! Password login for `pidoors gui --lan`.
//!
//! Without `--lan` the server listens on `127.0.0.1` only and none of this
//! is used. With it, requests from this computer still pass straight
//! through; any other machine must log in once with the password printed at
//! startup and then carries a session cookie. Sessions live in memory, so
//! restarting pidoors logs everyone out.
//!
//! The connection is plain HTTP: the password and the cookie can be read by
//! anyone who can watch the network. This is for a network you trust.

use std::{
    collections::HashSet,
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Form,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};

use crate::Shared;

const COOKIE: &str = "pidoors_session";
/// Wrong passwords in a row before logins are refused for [`LOCKOUT`].
const MAX_FAILURES: u32 = 8;
const LOCKOUT: Duration = Duration::from_secs(300);
const MIN_PASSWORD: usize = 8;

pub struct Auth {
    password: String,
    sessions: Mutex<HashSet<String>>,
    /// Consecutive wrong passwords, and when logins open again.
    failures: Mutex<(u32, Option<Instant>)>,
}

impl Auth {
    /// The password is `PIDOORS_PASSWORD` when set, otherwise a fresh random
    /// one for this run.
    pub fn new() -> anyhow::Result<Self> {
        let password = match std::env::var("PIDOORS_PASSWORD") {
            Ok(p) if p.chars().count() >= MIN_PASSWORD => p,
            Ok(_) => anyhow::bail!("PIDOORS_PASSWORD must be at least {MIN_PASSWORD} characters"),
            Err(_) => random_password()?,
        };
        Ok(Self {
            password,
            sessions: Mutex::new(HashSet::new()),
            failures: Mutex::new((0, None)),
        })
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    fn has_session(&self, token: &str) -> bool {
        self.sessions.lock().unwrap().contains(token)
    }

    fn locked(&self) -> bool {
        let mut f = self.failures.lock().unwrap();
        match f.1 {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                *f = (0, None);
                false
            }
            None => false,
        }
    }

    /// Check a password; on success returns a new session token.
    fn log_in(&self, given: &str) -> anyhow::Result<Option<String>> {
        if !same(given.as_bytes(), self.password.as_bytes()) {
            let mut f = self.failures.lock().unwrap();
            f.0 += 1;
            if f.0 >= MAX_FAILURES {
                f.1 = Some(Instant::now() + LOCKOUT);
            }
            return Ok(None);
        }
        *self.failures.lock().unwrap() = (0, None);
        let token = hex(&random_bytes::<16>()?);
        self.sessions.lock().unwrap().insert(token.clone());
        Ok(Some(token))
    }
}

/// Compare without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}

fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Twelve characters that are easy to read aloud and type on a phone
/// (no `0/o`, `1/l/i`), in three groups: about 60 bits.
fn random_password() -> std::io::Result<String> {
    const ALPHABET: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz23456789x";
    let bytes = random_bytes::<12>()?;
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect();
    Ok(chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-"))
}

/// This computer's address on the local network, for the startup message.
pub fn lan_ip() -> Option<IpAddr> {
    // Connecting a UDP socket sends nothing; it only picks the outgoing interface.
    let routed = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").map(|_| s))
        .and_then(|s| s.local_addr())
        .ok()
        .map(|a| a.ip());
    // With a VPN on, that interface is the tunnel, which a phone cannot
    // reach: prefer a home-network address when there is one.
    match routed {
        Some(IpAddr::V4(v4)) if v4.is_private() => routed,
        _ => {
            let out = std::process::Command::new("ifconfig").output().ok();
            let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            text.as_deref().and_then(private_ip).or(routed)
        }
    }
}

/// The first private IPv4 address in `ifconfig` output.
fn private_ip(ifconfig: &str) -> Option<IpAddr> {
    ifconfig.lines().find_map(|l| {
        let ip: Ipv4Addr = l
            .trim()
            .strip_prefix("inet ")?
            .split(' ')
            .next()?
            .parse()
            .ok()?;
        ip.is_private().then_some(IpAddr::V4(ip))
    })
}

fn session_cookie(req: &Request) -> Option<String> {
    let cookies = req.headers().get(header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|c| {
        let (k, v) = c.trim().split_once('=')?;
        (k == COOKIE).then(|| v.to_string())
    })
}

/// Let a request through when no login is required, it comes from this
/// computer, it is the login page itself, or it carries a live session.
pub async fn guard(
    State(st): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let Some(auth) = &st.auth else {
        return next.run(req).await;
    };
    // A tunnel or reverse proxy on this computer connects from loopback too,
    // on behalf of someone else: its forwarding headers give that away.
    let proxied = [
        "cf-connecting-ip",
        "x-forwarded-for",
        "forwarded",
        "x-real-ip",
    ]
    .iter()
    .any(|h| req.headers().contains_key(*h));
    let allowed = (peer.ip().is_loopback() && !proxied)
        || matches!(req.uri().path(), "/login" | "/logo.svg" | "/mark.svg")
        || session_cookie(&req).is_some_and(|t| auth.has_session(&t));
    if allowed {
        return next.run(req).await;
    }
    if req.uri().path() == "/" {
        Redirect::to("/login").into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

fn page(error: &str) -> Html<String> {
    let error = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{error}</p>")
    };
    Html(include_str!("../assets/login.html").replace("<!--error-->", &error))
}

pub async fn login_page() -> Html<String> {
    page("")
}

#[derive(serde::Deserialize)]
pub struct LoginForm {
    password: String,
}

pub async fn login(State(st): State<Arc<Shared>>, Form(form): Form<LoginForm>) -> Response {
    let Some(auth) = &st.auth else {
        return Redirect::to("/").into_response();
    };
    if auth.locked() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            page("Too many wrong passwords. Try again in a few minutes."),
        )
            .into_response();
    }
    // Slows guessing; a correct password waits too, so timing says nothing.
    tokio::time::sleep(Duration::from_millis(600)).await;
    match auth.log_in(&form.password) {
        Ok(Some(token)) => {
            let cookie =
                format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000");
            let mut res = Redirect::to("/").into_response();
            if let Ok(v) = HeaderValue::from_str(&cookie) {
                res.headers_mut().insert(header::SET_COOKIE, v);
            }
            res
        }
        Ok(None) => (StatusCode::UNAUTHORIZED, page("Wrong password.")).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            page(&format!("Could not start a session: {e}")),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ip_skips_loopback_and_tunnels() {
        let out = "lo0: flags\n\tinet 127.0.0.1 netmask 0xff000000\nutun6: flags\n\tinet 198.18.0.1 --> 198.18.0.1 netmask 0xffff0000\nen0: flags\n\tinet 192.168.0.135 netmask 0xffffff00 broadcast 192.168.0.255\n";
        assert_eq!(private_ip(out), Some("192.168.0.135".parse().unwrap()));
        assert_eq!(
            private_ip("lo0:\n\tinet 127.0.0.1 netmask 0xff000000\n"),
            None
        );
    }

    fn auth(password: &str) -> Auth {
        Auth {
            password: password.into(),
            sessions: Mutex::new(HashSet::new()),
            failures: Mutex::new((0, None)),
        }
    }

    #[test]
    fn compares_whole_strings() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
        assert!(!same(b"", b"a"));
    }

    #[test]
    fn right_password_opens_a_session() {
        let a = auth("correct horse");
        assert!(a.log_in("wrong").unwrap().is_none());
        let token = a.log_in("correct horse").unwrap().unwrap();
        assert!(a.has_session(&token));
        assert!(!a.has_session("made-up"));
    }

    #[test]
    fn locks_after_repeated_failures() {
        let a = auth("correct horse");
        for _ in 0..MAX_FAILURES {
            assert!(!a.locked());
            assert!(a.log_in("nope").unwrap().is_none());
        }
        assert!(a.locked());
    }

    #[test]
    fn generated_passwords_are_grouped_and_differ() {
        let p = random_password().unwrap();
        assert_eq!(p.len(), 14);
        assert_eq!(p.matches('-').count(), 2);
        assert_ne!(p, random_password().unwrap());
    }
}
