//! Which addresses a key may be sent to.

use crate::invalid;
use std::io;
use url::{Host, Url};

/// A site as it's kept: without anything after the last part of its path. Not encrypted only
/// counts for a device on the user's own network, by its number.
pub fn check_site(site: &str) -> io::Result<String> {
    let site = site.trim();
    let whole = if site.contains("://") { site.to_owned() } else { format!("https://{site}") };
    let url = Url::parse(&whole).map_err(|_| invalid(format!("\"{site}\" isn't a website")))?;
    let at_home = matches!(url.host(), Some(Host::Ipv4(ip)) if ip.is_private());
    if url.scheme() != "https" && !(url.scheme() == "http" && at_home) {
        return Err(invalid("the site has to start with https://"));
    }
    if url.host_str().is_none_or(|host| !host.contains(['.', ':'])) {
        return Err(invalid(format!("\"{site}\" isn't a website")));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("the site can't have a name or password in it"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("only the site, without ? or #"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// For the vault. Without encryption, an agent could listen in, or answer in the site's place.
pub fn check_https(site: &str) -> io::Result<String> {
    let site = check_site(site)?;
    match site.starts_with("https://") {
        true => Ok(site),
        false => Err(invalid("the vault only sends keys to https:// sites")),
    }
}

/// The address to send to, if it's on the key's site.
pub(crate) fn join(site: &str, address: &str) -> io::Result<Url> {
    let site = Url::parse(site).map_err(|_| invalid("that key's site is damaged"))?;
    let whole = match address.is_empty() || address.starts_with(['/', '?']) {
        true => format!("{}{address}", site.as_str().trim_end_matches('/')),
        false => address.to_owned(),
    };
    let url = Url::parse(&whole).map_err(|_| invalid(format!("\"{address}\" isn't an address")))?;
    let folder = site.path().trim_end_matches('/');
    let inside = url.path().strip_prefix(folder).is_some_and(|rest| {
        // Some servers read these as a way back out.
        let rest = rest.to_ascii_lowercase();
        let out = !folder.is_empty()
            && (rest.contains("..") || ["%2e", "%2f", "%5c"].iter().any(|one| rest.contains(one)));
        (rest.is_empty() || rest.starts_with('/')) && !out
    });
    // The origin is the scheme, host and port together.
    if url.origin() != site.origin() || !inside {
        return Err(invalid(format!("that key only goes to {}", site.as_str())));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("the address can't have a name or password in it"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_key_on_its_site() {
        let site = "https://api.pond.example/v1";
        let good = ["/frogs?a=1", "", "?a=1", "https://api.pond.example/v1/frogs"];
        for address in good {
            assert!(join(site, address).is_ok(), "{address}");
        }
        let bad = [
            "https://evil.example/v1/frogs",
            "https://api.pond.example.evil.example/v1",
            "https://api.pond.example@evil.example/v1",
            "https://me:pw@api.pond.example/v1",
            "http://api.pond.example/v1",
            "https://api.pond.example:8443/v1",
            "https://api.pond.example/v1x",
            "https://api.pond.example/v2",
            "/../v2",
            "/%2e%2e/v2",
            "/a%2f..%2fv2",
            ".evil.example/v1",
            "@evil.example/v1",
            ":8443/v1",
        ];
        for address in bad {
            assert!(join(site, address).is_err(), "{address}");
        }
        let whole = join("https://api.pond.example", "//evil.example/x").unwrap();
        assert_eq!(whole.host_str(), Some("api.pond.example"));
    }

    #[test]
    fn takes_only_real_sites() {
        assert_eq!(check_site("api.pond.example/").unwrap(), "https://api.pond.example");
        assert_eq!(check_site("http://192.168.1.5:8123").unwrap(), "http://192.168.1.5:8123");
        for bad in ["http://pond.example", "http://127.0.0.1", "pond", "ftp://a.b", "a.b/?c", ""] {
            assert!(check_site(bad).is_err(), "{bad}");
        }
        assert!(check_https("http://192.168.1.5").is_err());
    }
}
