// SPDX-License-Identifier: BSD-3-Clause
// Shared from DeckyKit (shared/rust/dk): change it there, then `kit sync`.

//! HTTPS a plugin can trust (`dk_net.py`), on the client of DeckyReloaded's core (`drl-core/src/net.rs`): rustls
//! with graviola, hyper, `.local` names through the system.
//!
//! - Only `https://` URLs on port 443, without `user:password@`, a `#fragment` or control characters. Every call
//!   names its `hosts` (`None` only on purpose); the first URL and every redirect pass the same check; with
//!   [`Redirects::Never`] any redirect is refused, with [`Redirects::To`] it must also go to one of those hosts.
//! - TLS is always verified (hostname and chain) against the Mozilla roots of `webpki-roots`, never turned off.
//!   (Python used the system's store: a server only a locally added root trusts is a difference.)
//! - The processor is checked before any TLS ([`cpu_supported`]): graviola stops the whole program on a processor
//!   without AES, AVX2, ADX, BMI2 (x86-64) or AES, SHA2, PMULL (ARM); there the request is refused instead.
//! - The whole request has a deadline (default 120 s, at most 1800 s) and can be cancelled ([`Cancel`]); each
//!   connect and read waits at most 30 s. A cancelled request never connects.
//! - At most `limit` bytes are accepted (`TooLarge`); a body shorter than its Content-Length or cut by the
//!   connection is an error, never a short body; [`get`] takes only HTTP 200 (`NetError` with `status`).
//! - With `sha256` given, other content is refused (`Mismatch`).
//! - Requests carry a User-Agent (some CDNs refuse a missing one).
//! - Errors say what went wrong without the URL; a failed certificate check is told apart by [`NetError::tls`].
//!
//! Deliberately not here yet (each comes with its first plugin): byte ranges, progress and spooling to a file
//! (FSR4Injector), `download` to a path. Not at all: retries, proxies, cookies, HTTP auth.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::header::{HeaderName, HeaderValue};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use crate::Error;

/// Each connect and read.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The whole request, by default.
pub const DEADLINE: Duration = Duration::from_secs(120);
/// The largest deadline: a large file over a slow link (45 MB at 25 kB/s).
pub const MAX_DEADLINE: Duration = Duration::from_secs(1800);
/// The largest body.
pub const MAX_BODY: usize = 256 * 1024 * 1024;
/// Sent with every request.
pub const USER_AGENT: &str = "DeckyKit/1 (Decky Loader plugin)";
const MAX_REDIRECTS: usize = 10;

/// A request that failed or was refused (`dk_net.NetError`, `TooLarge`, `Mismatch`; a bad bound is a `ValueError`).
#[derive(Clone, Debug, PartialEq)]
pub struct NetError {
    /// Python's class: `NetError`, `TooLarge`, `Mismatch` or `ValueError`.
    pub kind: &'static str,
    /// Why, without the URL.
    pub message: String,
    /// The HTTP status when the server answered with anything but 200.
    pub status: Option<u16>,
    /// The server's certificate failed verification.
    pub tls: bool,
}

impl NetError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            kind: "NetError",
            message: message.into(),
            status: None,
            tls: false,
        }
    }

    pub(crate) fn of(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            ..Self::new(message)
        }
    }
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<NetError> for Error {
    fn from(e: NetError) -> Self {
        Error::new(e.kind, e.message)
    }
}

/// `dk_net.is_certificate_error`: the request failed on the server's certificate.
pub fn is_certificate_error(error: &NetError) -> bool {
    error.tls
}

/// Stops a request: from the plugin's unload or the user's button.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<(AtomicBool, Notify)>);

impl Cancel {
    /// Not cancelled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel every request that has it.
    pub fn cancel(&self) {
        self.0.0.store(true, Ordering::SeqCst);
        self.0.1.notify_waiters();
    }

    /// Whether it was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.0.0.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.0.1.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Where a redirect may lead (`redirects=` of dk_net).
#[derive(Clone, Debug, PartialEq)]
pub enum Redirects {
    /// Wherever the first URL's `hosts` allow.
    Follow,
    /// Nowhere: a redirect is refused.
    Never,
    /// Only to these hosts (and the first URL's).
    To(Vec<String>),
}

// ---- addresses (drl-core's Url, normalized like aiohttp's yarl) ----

/// A checked `https://` address.
#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    /// The host, lower case.
    pub host: String,
    port: u16,
    /// Path and query.
    target: String,
}

impl Url {
    fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.trim().split_once("://")?;
        if !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at(end);
        if authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(rest) => {
                let (host, port) = rest.split_once(']')?;
                host.parse::<std::net::Ipv6Addr>().ok()?;
                match port {
                    "" => (host, ""),
                    port => (host, port.strip_prefix(':')?),
                }
            }
            None => {
                let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
                let valid = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
                // shortcut: a host that is not ASCII counts as none; needs IDNA tables, worth them once a plugin asks such a one
                if host.is_empty() || !host.chars().all(valid) {
                    return None;
                }
                (host, port)
            }
        };
        Some(Self {
            host: host.to_ascii_lowercase(),
            port: match port {
                "" => 443,
                port => port.parse().ok()?,
            },
            target: normalize(target),
        })
    }

    /// Where a `Location` header leads.
    fn join(&self, location: &str) -> Option<String> {
        if location.contains("://") {
            return Some(location.to_owned());
        }
        if let Some(rest) = location.strip_prefix("//") {
            return Some(format!("https://{rest}"));
        }
        let path = self.target.split('?').next().unwrap_or("/");
        let target = match location.chars().next() {
            None | Some('#') => self.target.clone(),
            Some('/') => location.to_owned(),
            Some('?') => format!("{path}{location}"),
            Some(_) => format!("{}/{location}", path.rsplit_once('/').map_or("", |p| p.0)),
        };
        Some(format!(
            "https://{}{}",
            self.host_header(),
            normalize(&target)
        ))
    }

    fn host_header(&self) -> String {
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        match self.port {
            443 => host,
            port => format!("{host}:{port}"),
        }
    }
}

fn normalize(target: &str) -> String {
    let target = target.split('#').next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = quote(path, false);
    let mut parts: Vec<&str> = vec![];
    let mut segments = path.split('/').skip(1).peekable();
    while let Some(part) = segments.next() {
        if part != "." && part != ".." {
            parts.push(part);
            continue;
        }
        if part == ".." {
            parts.pop();
        }
        if segments.peek().is_none() {
            parts.push("");
        }
    }
    let path = format!("/{}", parts.join("/"));
    if query.is_empty() {
        return path;
    }
    format!("{path}?{}", quote(query, true))
}

/// Percent-encodes what is not allowed; what is already encoded stays so, unless it did not need it.
fn quote(text: &str, query: bool) -> String {
    let bytes = text.as_bytes();
    let (safe, protected): (&[u8], &[u8]) = if query {
        (b"-._~!$'()*,?/:@", b"=+&;")
    } else {
        (b"-._~!$'()*,@:=&;", b"/+")
    };
    let is_safe = |b: u8| b.is_ascii_alphanumeric() || safe.contains(&b);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%'
            && let Some(decoded) = hex(bytes, i + 1)
        {
            if is_safe(decoded) {
                out.push(decoded as char);
            } else {
                out.push_str(&format!("%{decoded:02X}"));
            }
            i += 3;
            continue;
        }
        if is_safe(b) || protected.contains(&b) {
            out.push(b as char);
        } else if b == b' ' && query {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        i += 1;
    }
    out
}

fn hex(bytes: &[u8], at: usize) -> Option<u8> {
    let digit = |i| char::from(*bytes.get(i)?).to_digit(16);
    u8::try_from(digit(at)? * 16 + digit(at + 1)?).ok()
}

#[cfg(test)]
thread_local! {
    /// Tests reach a local server: its port, and the roots that trust it.
    static TEST: std::cell::RefCell<Option<(u16, Arc<ClientConfig>)>> = const { std::cell::RefCell::new(None) };
}

fn allowed_port(port: u16) -> bool {
    #[cfg(test)]
    if TEST.with(|t| t.borrow().as_ref().map(|t| t.0)) == Some(port) {
        return true;
    }
    port == 443
}

/// `url` when it is an allowed https URL (see the module's guarantees).
pub fn check_url(url: &str, hosts: Option<&[&str]>) -> Result<Url, NetError> {
    if url.len() > 8192 || url.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err(NetError::new("not a valid address"));
    }
    let plain = || NetError::new("only plain https:// addresses are allowed");
    let parsed = Url::parse(url)
        .filter(|u| allowed_port(u.port))
        .ok_or_else(plain)?;
    if url.contains('#') {
        return Err(plain());
    }
    if let Some(hosts) = hosts
        && !hosts.iter().any(|h| h.eq_ignore_ascii_case(&parsed.host))
    {
        return Err(NetError::new(format!(
            "{} is not an allowed host",
            parsed.host
        )));
    }
    Ok(parsed)
}

// ---- the client ----

/// What graviola needs; it stops the program on any other processor.
pub fn cpu_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::is_x86_feature_detected as has;
        has!("aes")
            && has!("ssse3")
            && has!("avx")
            && has!("avx2")
            && has!("adx")
            && has!("bmi1")
            && has!("bmi2")
            && has!("pclmulqdq")
    }
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::is_aarch64_feature_detected as has;
        has!("aes") && has!("sha2") && has!("pmull") && has!("neon")
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    false
}

/// Only on a processor graviola supports ([`cpu_supported`]).
fn tls_config() -> Arc<ClientConfig> {
    #[cfg(test)]
    if let Some(config) = TEST.with(|t| t.borrow().as_ref().map(|t| t.1.clone())) {
        return config;
    }
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            config_with(roots)
        })
        .clone()
}

fn config_with(roots: RootCertStore) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls_graviola::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the provider has TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// A static program only asks the DNS server; names the system finds in other ways (`.local` over mDNS) it asks the
/// system's own program for.
async fn lookup(host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
    let mut asked = Err(std::io::ErrorKind::NotFound.into());
    if !host.ends_with(".local") {
        asked = tokio::net::lookup_host((host, port)).await;
    }
    let error = match asked {
        Ok(addresses) => return Ok(addresses.collect()),
        Err(e) => e,
    };
    let argv = ["getent", "ahosts", "--", host];
    let found = crate::process::run(&argv, Duration::from_secs(5), Default::default()).await;
    let mut addresses = vec![];
    for line in found.map(|o| o.stdout_text()).unwrap_or_default().lines() {
        let address = line.split_whitespace().next().and_then(|a| a.parse().ok());
        if let Some(address) = address.map(|ip| std::net::SocketAddr::new(ip, port))
            && !addresses.contains(&address)
        {
            addresses.push(address);
        }
    }
    match addresses.is_empty() {
        true => Err(error),
        false => Ok(addresses),
    }
}

/// The first address that answers; the next one starts when one fails or after 250 ms.
async fn connect(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let addresses = lookup(host, port).await?;
    let mut attempts = tokio::task::JoinSet::new();
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address found");
    for address in addresses {
        attempts.spawn(TcpStream::connect(address));
        match tokio::time::timeout(Duration::from_millis(250), attempts.join_next()).await {
            Ok(Some(Ok(Ok(stream)))) => return Ok(stream),
            Ok(Some(Ok(Err(e)))) => last = e,
            _ => {}
        }
    }
    while let Some(attempt) = attempts.join_next().await {
        match attempt {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last = e,
            Err(_) => {}
        }
    }
    Err(last)
}

/// A request: [`request`] answers whatever the server answers.
#[derive(Clone, Debug)]
pub struct Options<'a> {
    /// Hosts the URL and its redirects may name; `None`: any https host, on purpose.
    pub hosts: Option<&'a [&'a str]>,
    /// Where redirects may lead.
    pub redirects: Redirects,
    /// More headers (a User-Agent is added unless given).
    pub headers: Vec<(String, String)>,
    /// The whole request, at most [`MAX_DEADLINE`].
    pub deadline: Duration,
    /// Stops it.
    pub cancel: Option<Cancel>,
    /// The largest body accepted, at most [`MAX_BODY`].
    pub limit: usize,
}

impl Options<'_> {
    /// For these hosts, with the defaults: follow redirects among them, 120 s, 1 MiB.
    pub fn hosts<'a>(hosts: &'a [&'a str]) -> Options<'a> {
        Options {
            hosts: Some(hosts),
            redirects: Redirects::Follow,
            headers: vec![],
            deadline: DEADLINE,
            cancel: None,
            limit: 1 << 20,
        }
    }
}

/// What the server answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    /// The HTTP status.
    pub status: u16,
    /// Its headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// The whole body.
    pub body: Vec<u8>,
}

impl Response {
    /// The first value of a header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn check_bounds(limit: usize, deadline: Duration) -> Result<(), NetError> {
    if !(1..=MAX_BODY).contains(&limit) {
        return Err(NetError::of(
            "ValueError",
            format!("limit must be 1..{MAX_BODY}"),
        ));
    }
    if deadline.is_zero() || deadline > MAX_DEADLINE {
        let message = format!(
            "deadline must be in (0, {}] seconds",
            MAX_DEADLINE.as_secs()
        );
        return Err(NetError::of("ValueError", message));
    }
    Ok(())
}

/// `method url` with `body`; any status is an answer, a redirect is followed as `options` allow.
pub async fn request(
    method: &str,
    url: &str,
    body: &[u8],
    options: &Options<'_>,
) -> Result<Response, NetError> {
    let mut url_now = check_url(url, options.hosts)?;
    check_bounds(options.limit, options.deadline)?;
    let method = hyper::Method::from_bytes(method.as_bytes())
        .map_err(|_| NetError::of("ValueError", "not an HTTP method"))?;
    if options.cancel.as_ref().is_some_and(Cancel::is_cancelled) {
        return Err(NetError::new("cancelled")); // never start a request nobody waits for
    }
    if !cpu_supported() {
        return Err(NetError::new(
            "could not connect (this processor lacks the instructions secure connections need)",
        ));
    }
    let work = async {
        let (mut method, mut body) = (method, Bytes::copy_from_slice(body));
        for redirect in 0..=MAX_REDIRECTS {
            let response = send_once(&method, &url_now, body.clone(), options).await?;
            let status = response.status;
            let location = response.header("location").map(str::to_owned);
            let Some(location) = location.filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308))
            else {
                return Ok(response);
            };
            if redirect == MAX_REDIRECTS {
                return Err(NetError {
                    status: Some(status),
                    ..NetError::new(format!("HTTP {status}"))
                });
            }
            if options.redirects == Redirects::Never {
                return Err(NetError::new(
                    "the server redirected the request, which is not allowed here",
                ));
            }
            let next = url_now.join(&location).unwrap_or(location);
            let checked = check_url(&next, options.hosts)?;
            if let Redirects::To(hosts) = &options.redirects {
                let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
                check_url(&next, Some(&hosts))?;
            }
            if (status == 303 && method != hyper::Method::HEAD)
                || (matches!(status, 301 | 302) && method == hyper::Method::POST)
            {
                method = hyper::Method::GET;
                body = Bytes::new();
            }
            url_now = checked;
        }
        unreachable!("the loop returns")
    };
    let cancelled = async {
        match &options.cancel {
            Some(cancel) => cancel.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        result = tokio::time::timeout(options.deadline, work) => {
            result.unwrap_or_else(|_| Err(NetError::new("the server took too long")))
        }
        () = cancelled => Err(NetError::new("cancelled")),
    }
}

fn network(e: &dyn std::fmt::Display) -> NetError {
    let reason = e.to_string();
    let reason: String = reason.chars().take(200).collect();
    NetError::new(format!("could not connect ({reason})"))
}

/// getaddrinfo's errors as glibc (SteamOS, Python's `socket.gaierror`) names them: (musl's text, code, glibc's text).
const GAI: [(&str, i32, &str); 11] = [
    ("Invalid flags", -1, "Bad value for ai_flags"),
    ("Name does not resolve", -2, "Name or service not known"),
    ("Try again", -3, "Temporary failure in name resolution"),
    (
        "Non-recoverable error",
        -4,
        "Non-recoverable failure in name resolution",
    ),
    (
        "No address associated with hostname",
        -5,
        "No address associated with hostname",
    ),
    (
        "Unrecognized address family or invalid length",
        -6,
        "ai_family not supported",
    ),
    ("Unrecognized socket type", -7, "ai_socktype not supported"),
    (
        "Unrecognized service",
        -8,
        "Servname not supported for ai_socktype",
    ),
    ("Out of memory", -10, "Memory allocation failure"),
    ("System error", -11, "System error"),
    ("Overflow", -12, "Argument buffer overflow"),
];

/// Python's `str()` of a connection's OS error: `[Errno N] <glibc's text>`, a failed name lookup as
/// `socket.gaierror` shows it (`[Errno -2] Name or service not known`), anything else (TLS) as it is.
fn reason(e: &std::io::Error) -> String {
    #[cfg(unix)]
    if let Some(n) = e.raw_os_error() {
        return Error::os(Some(n), "").message().to_owned();
    }
    let text = e.to_string();
    if let Some(gai) = text.strip_prefix("failed to lookup address information: ") {
        let found = GAI
            .iter()
            .find(|(musl, _, glibc)| gai == *musl || gai == *glibc);
        if let Some((_, code, glibc)) = found {
            return format!("[Errno {code}] {glibc}");
        }
    }
    text
}

/// Whether an I/O error of the TLS handshake is a certificate that failed verification.
fn certificate(e: &std::io::Error) -> bool {
    use tokio_rustls::rustls::Error as Tls;
    let inner = e.get_ref().and_then(|inner| inner.downcast_ref::<Tls>());
    matches!(
        inner,
        Some(Tls::InvalidCertificate(_) | Tls::NoCertificatesPresented)
    )
}

async fn send_once(
    method: &hyper::Method,
    url: &Url,
    body: Bytes,
    options: &Options<'_>,
) -> Result<Response, NetError> {
    let connecting = async {
        let tcp = connect(&url.host, url.port).await?;
        let _ = tcp.set_nodelay(true);
        let name = url.host.clone().try_into().map_err(std::io::Error::other)?;
        TlsConnector::from(tls_config()).connect(name, tcp).await
    };
    let stream = match tokio::time::timeout(TIMEOUT, connecting).await {
        Err(_) => return Err(network(&"timed out")),
        Ok(Err(e)) => {
            let tls = certificate(&e);
            return Err(NetError {
                tls,
                ..network(&reason(&e))
            });
        }
        Ok(Ok(stream)) => stream,
    };
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| network(&e))?;
    tokio::spawn(connection); // ends when the body is read or dropped
    let mut request = Request::new(Full::new(body));
    *request.method_mut() = method.clone();
    *request.uri_mut() = url
        .target
        .parse()
        .map_err(|_| NetError::new("not a valid address"))?;
    let headers = request.headers_mut();
    let host = HeaderValue::from_str(&url.host_header())
        .map_err(|_| NetError::new("not a valid address"))?;
    headers.insert(hyper::header::HOST, host);
    headers.insert(
        hyper::header::USER_AGENT,
        HeaderValue::from_static(USER_AGENT),
    );
    headers.insert(
        hyper::header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers.insert(hyper::header::CONNECTION, HeaderValue::from_static("close"));
    for (name, value) in &options.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| NetError::of("ValueError", "not a header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| NetError::of("ValueError", "not a header value"))?;
        headers.insert(name, value);
    }
    let reply = tokio::time::timeout(TIMEOUT, sender.send_request(request)).await;
    let reply = match reply {
        Err(_) => return Err(network(&"timed out")),
        Ok(reply) => reply.map_err(|e| network(&e))?,
    };
    let status = reply.status().as_u16();
    let headers: Vec<(String, String)> = reply
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let expected = reply
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u64>().ok());
    let too_large = || NetError::of("TooLarge", "larger than expected");
    if expected.is_some_and(|n| n > options.limit as u64) {
        return Err(too_large());
    }
    let short = || NetError::new("the connection dropped before the end");
    let mut incoming = reply.into_body();
    let mut data = vec![];
    loop {
        let frame = match tokio::time::timeout(TIMEOUT, incoming.frame()).await {
            Err(_) => return Err(network(&"The read operation timed out")),
            Ok(None) => break,
            Ok(Some(Err(_))) => return Err(short()), // the connection ended inside the body
            Ok(Some(Ok(frame))) => frame,
        };
        if let Ok(chunk) = frame.into_data() {
            data.extend_from_slice(&chunk);
            if data.len() > options.limit {
                return Err(too_large());
            }
        }
    }
    if expected.is_some_and(|n| n != data.len() as u64) {
        return Err(short());
    }
    Ok(Response {
        status,
        headers,
        body: data,
    })
}

/// The body of `url` (at most `options.limit` bytes); only HTTP 200 is an answer. With `sha256`, other content is
/// refused (`Mismatch`).
pub async fn get(
    url: &str,
    sha256: Option<&str>,
    options: &Options<'_>,
) -> Result<Vec<u8>, NetError> {
    let response = request("GET", url, b"", options).await?;
    if response.status != 200 {
        let status = response.status;
        return Err(NetError {
            status: Some(status),
            ..NetError::new(format!("HTTP {status}"))
        });
    }
    if let Some(expected) = sha256 {
        use sha2::Digest;
        let digest = crate::fs::hex(&sha2::Sha256::digest(&response.body));
        if !expected.is_empty() && digest != expected.to_ascii_lowercase() {
            return Err(NetError::of(
                "Mismatch",
                "not the expected file (SHA-256 differs)",
            ));
        }
    }
    Ok(response.body)
}

#[cfg(test)]
mod tests;
