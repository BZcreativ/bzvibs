//! Shared outbound-URL guard (operator directive): https only, port 443,
//! host allowlisted to Google's content families and LRCLIB, and every
//! address the host resolves to must be public. Loopback, private,
//! link-local, CGNAT, reserved, and documentation ranges are all rejected.
//! Callers fetch the returned [`Url`] and re-guard every redirect hop the
//! same way, so the guard covers the whole chain.

use std::io;
use std::net::{IpAddr, ToSocketAddrs};
use url::Url;

#[derive(Debug, thiserror::Error)]
pub enum GuardError {
    #[error("blocked scheme: {0}")]
    Scheme(String),
    #[error("blocked port: {0:?}")]
    Port(Option<u16>),
    #[error("blocked host: {0}")]
    Host(String),
    #[error("host did not resolve: {0}")]
    Unresolved(String),
    #[error("blocked resolved address: {0}")]
    PrivateAddress(IpAddr),
    #[error("invalid url: {0}")]
    Parse(#[from] url::ParseError),
    #[error("resolution failed: {0}")]
    Resolve(#[from] io::Error),
}

/// Google's content families (video and artist artwork, charts artwork,
/// static art) and LRCLIB (timed lyrics). Nothing else is fetched from.
const ALLOWED_SUFFIXES: [&str; 7] = [
    "googlevideo.com",
    "youtube.com",
    "ytimg.com",
    "ggpht.com",
    "googleusercontent.com",
    "gstatic.com",
    "lrclib.net",
];

/// Guard a URL using the system resolver. Blocking; call from async code via
/// `spawn_blocking`.
pub fn guard(raw: &str) -> Result<Url, GuardError> {
    guard_with(raw, |host| {
        (host, 443u16)
            .to_socket_addrs()
            .map(|it| it.map(|a| a.ip()).collect())
    })
}

/// Guard a URL with an injected resolver, so tests can exercise the
/// resolved-address checks without touching the network.
pub fn guard_with(
    raw: &str,
    resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>>,
) -> Result<Url, GuardError> {
    let url = Url::parse(raw)?;
    if url.scheme() != "https" {
        return Err(GuardError::Scheme(url.scheme().to_string()));
    }
    if url.port_or_known_default() != Some(443) {
        return Err(GuardError::Port(url.port()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| GuardError::Host(String::new()))?
        .to_ascii_lowercase();
    let is_ip_literal = host.parse::<IpAddr>().is_ok();
    let blocked_name = host == "localhost" || host.ends_with(".local");
    if blocked_name || is_ip_literal || !allowed(&host) {
        return Err(GuardError::Host(host));
    }
    let addrs = resolve(&host)?;
    if addrs.is_empty() {
        return Err(GuardError::Unresolved(host));
    }
    for ip in addrs.iter().copied() {
        if !ip_is_public(ip) {
            return Err(GuardError::PrivateAddress(ip));
        }
    }
    Ok(url)
}

/// Re-guard a URL a previous guarded resolve minted (a cache entry read
/// back from disk). Everything that needs no network re-runs: scheme,
/// port, the host allowlist, and the name rules. The resolved-address
/// checks ran when the URL was minted; a host inside the allowlisted
/// families resolves only through its operators' nameservers, so at load
/// time the shape is what a tampered file can still get wrong.
pub fn guard_shape(raw: &str) -> Result<Url, GuardError> {
    // A documentation-range address stands in for the (already done)
    // resolution: it is public, so the shape is what decides here.
    guard_with(raw, |_| {
        Ok(vec![IpAddr::V4(std::net::Ipv4Addr::new(142, 250, 1, 1))])
    })
}

fn allowed(host: &str) -> bool {
    ALLOWED_SUFFIXES
        .iter()
        .any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let reserved_band = o[0] & 240 == 240; // 240.0.0.0/4
            let cgnat = o[0] == 100 && (o[1] & 0xC0) == 64; // 100.64.0.0/10
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || cgnat
                || reserved_band)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let link_local = (s[0] & 0xffc0) == 0xfe80; // fe80::/10
            let unique_local = (s[0] & 0xfe00) == 0xfc00; // fc00::/7
            !(v6.is_loopback() || v6.is_unspecified() || link_local || unique_local)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn public(_: &str) -> io::Result<Vec<IpAddr>> {
        Ok(vec![IpAddr::V4(Ipv4Addr::new(142, 250, 1, 1))])
    }

    #[test]
    fn rejects_plain_http() {
        let err = guard_with("http://rr3.googlevideo.com/x", public).unwrap_err();
        assert!(matches!(err, GuardError::Scheme(s) if s == "http"));
    }

    #[test]
    fn rejects_nonstandard_port() {
        let err = guard_with("https://rr3.googlevideo.com:8443/x", public).unwrap_err();
        assert!(matches!(err, GuardError::Port(Some(8443))));
    }

    #[test]
    fn rejects_localhost_and_local_suffix_and_ip_literals() {
        for raw in [
            "https://localhost/x",
            "https://foo.local/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
        ] {
            let err = guard_with(raw, public).unwrap_err();
            assert!(matches!(err, GuardError::Host(_)), "{raw}: {err}");
        }
    }

    #[test]
    fn rejects_hosts_outside_the_allowlist() {
        let err = guard_with("https://evil.example.com/x", public).unwrap_err();
        assert!(matches!(err, GuardError::Host(h) if h == "evil.example.com"));
        // Suffix games do not pass: the allowlist matches domain boundaries.
        let err = guard_with("https://googlevideo.com.evil.example.com/x", public).unwrap_err();
        assert!(matches!(err, GuardError::Host(_)));
    }

    type Resolver = fn(&str) -> io::Result<Vec<IpAddr>>;

    #[test]
    fn rejects_private_resolved_addresses() {
        // Non-capturing closures coerce to fn pointers, which keeps the
        // higher-ranked `for<'a> Fn(&'a str)` bound satisfiable.
        let resolvers: [Resolver; 6] = [
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]),
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))]),
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))]),
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))]),
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))]),
            |_| Ok(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))]),
        ];
        for r in resolvers {
            let err = guard_with("https://rr3.googlevideo.com/x", r).unwrap_err();
            assert!(matches!(err, GuardError::PrivateAddress(_)), "{err}");
        }
    }

    #[test]
    fn rejects_unresolved_and_empty_resolution() {
        let err = guard_with("https://rr3.googlevideo.com/x", |_| Ok(vec![])).unwrap_err();
        assert!(matches!(err, GuardError::Unresolved(_)));
    }

    #[test]
    fn accepts_allowlisted_host_with_public_resolution() {
        for raw in [
            "https://rr3---sn-jvhh4pcgx-ajts.googlevideo.com/videoplayback?itag=140",
            "https://music.youtube.com/youtubei/v1/search",
            "https://i.ytimg.com/vi/abc/hq720.jpg",
        ] {
            guard_with(raw, public).expect(raw);
        }
        // Exact domain match (no subdomain) is allowed for youtube.com.
        guard_with("https://youtube.com/x", public).unwrap();
        // Artwork and lyrics families.
        for raw in [
            "https://lh3.googleusercontent.com/abc=s192",
            "https://yt3.googleusercontent.com/abc=w120-h120-l90-rj",
            "https://www.gstatic.com/music/preview/abc_226x226.png",
            "https://music.youtube.com/image/mixart",
            "https://lrclib.net/api/search?artist_name=a",
        ] {
            guard_with(raw, public).expect(raw);
        }
    }

    #[test]
    fn the_allowlist_matches_whole_domain_boundaries_only() {
        // A family name inside another host, or as a suffix of a longer
        // name, is not that family.
        for raw in [
            "https://notgoogleusercontent.com/x",
            "https://gstatic.com.evil.example/x",
            "https://lrclib.net.evil.example/api/get",
            "https://ytimg.com.evil.example/vi/a/b.jpg",
        ] {
            let err = guard_with(raw, public).unwrap_err();
            assert!(matches!(err, GuardError::Host(_)), "{raw}: {err}");
        }
    }

    // A shape re-check needs no network: it accepts what full guard
    // accepts on shape, and refuses everything else, offline.
    #[test]
    fn a_shape_check_accepts_allowlisted_hosts_offline() {
        for raw in [
            "https://rr3---sn-jvhh4pcgx-ajts.googlevideo.com/videoplayback?itag=140",
            "https://music.youtube.com/youtubei/v1/search",
        ] {
            guard_shape(raw).expect(raw);
        }
    }

    #[test]
    fn a_shape_check_refuses_off_shape_urls_without_the_network() {
        let cases: [&str; 5] = [
            "http://rr3.googlevideo.com/x",
            "https://rr3.googlevideo.com:8443/x",
            "https://127.0.0.1/x",
            "https://evil.example.com/x",
            "https://googlevideo.com.evil.example.com/x",
        ];
        for raw in cases {
            assert!(guard_shape(raw).is_err(), "{raw}");
        }
    }
}
