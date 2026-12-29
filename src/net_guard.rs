use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;
use url::Url;

const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone)]
pub struct SafeFetchResult {
    pub final_url: String,
    pub status: u16,
    pub etag: Option<String>,
    pub content_type: String,
    pub body: String,
    pub not_modified: bool,
}

fn is_disallowed_ipv4(v4: Ipv4Addr) -> Option<&'static str> {
    let o = v4.octets();
    if v4.is_unspecified() {
        return Some("unspecified IPv4");
    }
    if v4.is_loopback() {
        return Some("loopback IPv4");
    }
    if v4.is_private() {
        return Some("private RFC1918 IPv4");
    }
    if v4.is_link_local() {
        return Some("link-local/metadata IPv4");
    }
    if v4.is_broadcast() {
        return Some("broadcast IPv4");
    }
    if v4.is_multicast() {
        return Some("multicast IPv4");
    }
    if v4.is_documentation() {
        return Some("documentation IPv4");
    }
    // CGNAT 100.64.0.0/10
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return Some("CGNAT IPv4");
    }
    // Benchmarking 198.18.0.0/15
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return Some("benchmarking IPv4");
    }
    // IETF protocol assignments 192.0.0.0/24
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return Some("reserved IETF IPv4");
    }
    // Reserved 240.0.0.0/4
    if o[0] >= 240 {
        return Some("reserved IPv4");
    }
    None
}

fn is_disallowed_ipv6(v6: Ipv6Addr) -> Option<&'static str> {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped);
    }
    if v6.is_unspecified() {
        return Some("unspecified IPv6");
    }
    if v6.is_loopback() {
        return Some("loopback IPv6");
    }
    if v6.is_multicast() {
        return Some("multicast IPv6");
    }
    let segs = v6.segments();
    // Unique local addresses fc00::/7
    if (segs[0] & 0xfe00) == 0xfc00 {
        return Some("unique-local IPv6");
    }
    // Link-local unicast fe80::/10
    if (segs[0] & 0xffc0) == 0xfe80 {
        return Some("link-local IPv6");
    }
    // Documentation 2001:db8::/32
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return Some("documentation IPv6");
    }
    None
}

/// Reject loopback, private, link-local, metadata, CGNAT, and other non-public IPs.
pub fn validate_ip(ip: IpAddr) -> Result<(), String> {
    match ip {
        IpAddr::V4(v4) => {
            if let Some(reason) = is_disallowed_ipv4(v4) {
                return Err(format!("SSRF blocked: {v4} ({reason})"));
            }
        }
        IpAddr::V6(v6) => {
            if let Some(reason) = is_disallowed_ipv6(v6) {
                return Err(format!("SSRF blocked: {v6} ({reason})"));
            }
        }
    }
    Ok(())
}

/// Validate URL scheme, host, and every resolved IP address before connecting.
pub fn validate_url_and_resolve(url_str: &str) -> Result<(Url, Vec<SocketAddr>), String> {
    let parsed = Url::parse(url_str.trim()).map_err(|e| format!("Invalid URL: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("SSRF blocked: unsupported scheme '{scheme}'"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("SSRF blocked: URL userinfo is not allowed".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Invalid URL: missing host".to_string())?;
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(format!("SSRF blocked: disallowed local hostname '{host}'"));
    }

    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "Invalid URL: unknown port".to_string())?;

    // Check literal IP first without DNS if applicable.
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        validate_ip(ip)?;
        return Ok((parsed, vec![SocketAddr::new(ip, port)]));
    }

    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("DNS resolution returned no addresses for {host}"));
    }
    for addr in &addrs {
        validate_ip(addr.ip())?;
    }
    Ok((parsed, addrs))
}

#[derive(Debug)]
struct PinnedResolver(Vec<SocketAddr>);

impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        if self.0.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        let mut resolved = self.empty();
        for addr in &self.0 {
            if resolved.try_push(*addr).is_err() {
                break;
            }
        }
        Ok(resolved)
    }
}

/// Fetch a URL safely with SSRF validation on the initial URL and every redirect hop.
/// Connects using a pinned resolver built from the validated addresses so DNS rebinding
/// cannot swap in a disallowed IP between validation and connect.
pub fn fetch_url_safe(
    url_str: &str,
    timeout_ms: u64,
    max_bytes: usize,
    if_none_match: Option<&str>,
) -> Result<SafeFetchResult, String> {
    let mut current_url = url_str.trim().to_string();
    for hop in 0..=MAX_REDIRECTS {
        let (parsed, addrs) = validate_url_and_resolve(&current_url)?;
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(timeout_ms)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::default(),
            PinnedResolver(addrs),
        );
        let mut req = agent
            .get(parsed.as_str())
            .header("User-Agent", concat!("ctxbuf/", env!("CARGO_PKG_VERSION")));
        if hop == 0
            && let Some(etag) = if_none_match.filter(|s| !s.trim().is_empty())
        {
            req = req.header("If-None-Match", etag);
        }

        let mut resp = req
            .call()
            .map_err(|e| format!("HTTP request failed: {e}"))?;
        let status = resp.status().as_u16();

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(format!("Too many redirects (>{MAX_REDIRECTS})"));
            }
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("Redirect HTTP {status} missing Location header"))?;
            let next = parsed
                .join(loc)
                .map_err(|e| format!("Invalid redirect Location '{loc}': {e}"))?;
            current_url = next.to_string();
            continue;
        }

        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        if status == 304 {
            return Ok(SafeFetchResult {
                final_url: parsed.to_string(),
                status,
                etag,
                content_type,
                body: String::new(),
                not_modified: true,
            });
        }

        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }

        let mut reader = resp.body_mut().as_reader();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let remain = max_bytes.saturating_sub(buf.len());
            if remain == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n.min(remain)]);
        }

        return Ok(SafeFetchResult {
            final_url: parsed.to_string(),
            status,
            etag,
            content_type,
            body: String::from_utf8_lossy(&buf).into_owned(),
            not_modified: false,
        });
    }

    Err("Redirect loop".to_string())
}
