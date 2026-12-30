//! Finding what's on the network: the ways devices announce themselves (UPnP, mDNS and Govee's
//! own), and what this computer can see for itself.

use crate::send::{hear, http};
use if_addrs::IfAddr;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::process::Command;
use std::thread;
use std::time::Duration;

/// What's known about each, and its network card's address.
type Found = BTreeMap<IpAddr, BTreeSet<String>>;

/// Not the networks of containers, virtual machines and VPNs, which nobody means.
const OTHERS: [&str; 15] = [
    "docker",
    "br-",
    "veth",
    "virbr",
    "podman",
    "cni",
    "vEthernet",
    "tun",
    "tap",
    "wg",
    "ppp",
    "tailscale",
    "zt",
    "proton",
    "nordlynx",
];

/// This computer's address on each network it's on, and how many bits of it are the network's.
pub fn networks() -> io::Result<Vec<(Ipv4Addr, u8)>> {
    let all = if_addrs::get_if_addrs()?.into_iter();
    let real = all.filter(|one| !OTHERS.iter().any(|other| one.name.starts_with(other)));
    let networks = real.filter_map(|one| match one.addr {
        // Only two fit in anything smaller, which is how VPNs do it.
        IfAddr::V4(own) if own.ip.is_private() && own.prefixlen <= 30 => {
            Some((own.ip, own.prefixlen))
        }
        _ => None,
    });
    Ok(networks.collect())
}

pub fn devices() -> io::Result<String> {
    let networks = networks()?;
    if networks.is_empty() {
        return Err(io::Error::other("this computer isn't on a local network"));
    }
    let own: Vec<_> = networks.iter().map(|(own, _)| *own).collect();
    let (mut found, mut problems) = (Found::new(), vec![]);
    thread::scope(|scope| {
        let mut looks = vec![("Govee lights", scope.spawn(|| govee(&own)))];
        for (own, bits) in &networks {
            looks.push(("UPnP", scope.spawn(move || upnp(*own))));
            looks.push(("mDNS", scope.spawn(move || mdns(*own))));
            looks.push(("the network", scope.spawn(move || knock(*own, *bits))));
        }
        for (what, look) in looks {
            match look.join() {
                Ok(Ok(some)) => {
                    for (address, about) in some {
                        found.entry(address).or_default().extend(about);
                    }
                }
                Ok(Err(error)) => problems.push(format!("Couldn't look for {what}: {error}")),
                Err(_) => problems.push(format!("Looking for {what} broke")),
            }
        }
    });
    let cards = cards();
    for address in cards.keys() {
        found.entry(*address).or_default();
    }
    let mut lines = vec![];
    for (address, about) in found.iter().filter(|(address, _)| !own.iter().any(|o| o == *address)) {
        let card = cards.get(address).map(|card| format!(" ({card})")).unwrap_or_default();
        let about = about.iter().cloned().collect::<Vec<_>>().join("; ");
        let about = if about.is_empty() { "doesn't say what it is".into() } else { about };
        lines.push(format!("{address}{card}: {about}"));
    }
    if lines.is_empty() {
        lines.push("Nothing answered. A firewall on this computer can block the answers.".into());
    }
    lines.extend(problems);
    Ok(lines.join("\n"))
}

/// They answer on a port of their own, whichever one asked.
fn govee(own: &[Ipv4Addr]) -> io::Result<Found> {
    let socket = UdpSocket::bind(("0.0.0.0", 4002)).map_err(|error| {
        io::Error::new(error.kind(), format!("something else is using port 4002 ({error})"))
    })?;
    let ask = r#"{"msg":{"cmd":"scan","data":{"account_topic":"reserve"}}}"#;
    for own in own {
        UdpSocket::bind((*own, 0))?.send_to(ask.as_bytes(), ("239.255.255.250", 4001))?;
    }
    let mut found = Found::new();
    hear(&socket, Duration::from_secs(3), |from, answer| {
        let Ok(answer) = serde_json::from_slice::<Value>(answer) else { return };
        if answer["msg"]["cmd"] == "scan" {
            let model = answer["msg"]["data"]["sku"].as_str().unwrap_or("light");
            found.entry(from.ip()).or_default().insert(format!("Govee {model}, LAN Control on"));
        }
    })?;
    Ok(found)
}

fn upnp(own: Ipv4Addr) -> io::Result<Found> {
    let socket = UdpSocket::bind((own, 0))?;
    let ask = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\n\
               MX: 2\r\nST: ssdp:all\r\n\r\n";
    socket.send_to(ask.as_bytes(), ("239.255.255.250", 1900))?;
    let mut pages: BTreeMap<IpAddr, BTreeSet<String>> = BTreeMap::new();
    let mut found = Found::new();
    hear(&socket, Duration::from_secs(3), |from, answer| {
        let answer = String::from_utf8_lossy(answer);
        let about = found.entry(from.ip()).or_default();
        for line in answer.lines() {
            let Some((key, value)) = line.split_once(':') else { continue };
            match key.to_ascii_lowercase().as_str() {
                "server" => drop(about.insert(value.trim().into())),
                "location" => drop(pages.entry(from.ip()).or_default().insert(value.trim().into())),
                _ => {}
            }
        }
    })?;
    // Each has a page about itself. It only counts if it's the device's own.
    thread::scope(|scope| {
        let asked = pages.iter().map(|(address, pages)| {
            let page = pages.first().filter(|page| page.contains(&format!("//{address}")));
            (address, page.map(|page| scope.spawn(|| http("GET", page, &Map::new(), None))))
        });
        for (address, page) in asked.collect::<Vec<_>>() {
            let Some(Ok(Ok(page))) = page.map(|page| page.join()) else { continue };
            let part = |name: &str| {
                let (_, rest) = page.split_once(&format!("<{name}>"))?;
                Some(rest.split_once('<')?.0.trim().to_owned())
            };
            let named = [part("friendlyName"), part("modelName")].into_iter().flatten();
            found.entry(*address).or_default().extend(named.filter(|name| !name.is_empty()));
        }
    });
    Ok(found)
}

/// Asks what kinds of service there are, then who has each.
fn mdns(own: Ipv4Addr) -> io::Result<Found> {
    let socket = UdpSocket::bind((own, 0))?;
    let mut kinds: BTreeSet<String> =
        ["_hue", "_wled", "_http", "_googlecast", "_airplay", "_ipp", "_hap", "_sonos"]
            .map(|kind| format!("{kind}._tcp.local"))
            .into();
    let mut found = Found::new();
    let mut asked = BTreeSet::new();
    let everything = "_services._dns-sd._udp.local";
    for round in 0..2 {
        let mut ask: Vec<_> = kinds.difference(&asked).cloned().collect();
        asked.extend(ask.iter().cloned());
        if round == 0 {
            ask.push(everything.into());
        }
        for name in ask {
            socket.send_to(&question(&name), ("224.0.0.251", 5353))?;
        }
        hear(&socket, Duration::from_millis(1500), |from, answer| {
            for (name, points_to) in pointers(answer).unwrap_or_default() {
                if name == everything {
                    kinds.insert(points_to);
                } else if let Some(own) = points_to.strip_suffix(&format!(".{name}")) {
                    let kind = name.trim_end_matches(".local");
                    found.entry(from.ip()).or_default().insert(format!("{own} [{kind}]"));
                }
            }
        })?;
    }
    Ok(found)
}

/// A DNS question for a name's pointers (12), with the answer to come straight back.
fn question(name: &str) -> Vec<u8> {
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        packet.push(label.len() as u8);
        packet.extend(label.as_bytes());
    }
    packet.extend([0, 0, 12, 0x80, 1]);
    packet
}

/// The names in a DNS answer that point to others. None if it's cut off or makes no sense.
fn pointers(packet: &[u8]) -> Option<Vec<(String, String)>> {
    let number = |at: usize| Some(u16::from_be_bytes(packet.get(at..at + 2)?.try_into().ok()?));
    let mut at = 12;
    for _ in 0..number(4)? {
        at = read_name(packet, at)?.1 + 4;
    }
    let mut found = vec![];
    let records = u32::from(number(6)?) + u32::from(number(8)?) + u32::from(number(10)?);
    for _ in 0..records {
        let (name, after) = read_name(packet, at)?;
        let (kind, length) = (number(after)?, number(after + 8)?);
        if kind == 12 {
            found.push((name, read_name(packet, after + 10)?.0));
        }
        at = after + 10 + usize::from(length);
    }
    Some(found)
}

/// A name, and where it ends. A name can carry on somewhere earlier in the packet.
fn read_name(packet: &[u8], mut at: usize) -> Option<(String, usize)> {
    let (mut labels, mut end) = (vec![], None);
    // More than any name has, so one that points at itself stops.
    for _ in 0..128 {
        let length = usize::from(*packet.get(at)?);
        match length {
            0 => return Some((labels.join("."), end.unwrap_or(at + 1))),
            1..64 => {
                labels.push(String::from_utf8_lossy(packet.get(at + 1..at + 1 + length)?));
                at += 1 + length;
            }
            _ => {
                end = end.or(Some(at + 2));
                at = (length & 0x3f) << 8 | usize::from(*packet.get(at + 1)?);
            }
        }
    }
    None
}

/// Sends every address near this one a message nobody listens for, so that this computer looks
/// up who's there.
fn knock(own: Ipv4Addr, bits: u8) -> io::Result<Found> {
    let socket = UdpSocket::bind((own, 0))?;
    for near in neighbours(own, bits) {
        // One that isn't there is fine.
        let _ = socket.send_to(&[0], (near, 9));
    }
    thread::sleep(Duration::from_secs(2));
    Ok(Found::new())
}

/// At most the 254 around it, however big the network is.
fn neighbours(own: Ipv4Addr, bits: u8) -> impl Iterator<Item = Ipv4Addr> {
    let size = 1 << (32 - bits.clamp(24, 30));
    let first = u32::from(own) & !(size - 1);
    (first + 1..first + size - 1).map(Ipv4Addr::from)
}

/// The network cards this computer has met lately.
fn cards() -> BTreeMap<IpAddr, String> {
    let arp = |how| Command::new("arp").arg(how).output().map(|o| o.stdout).unwrap_or_default();
    let known = match std::env::consts::OS {
        "windows" => arp("-a"),
        // Without the n, it asks for everyone's name first, which can take minutes.
        "macos" => arp("-an"),
        _ => std::fs::read("/proc/net/arp").unwrap_or_default(),
    };
    read_cards(&String::from_utf8_lossy(&known))
}

/// A network card's address. A Mac leaves out zeros: `a:4e` is `0a:4e`.
fn card(word: &str) -> Option<String> {
    let parts: Vec<_> = word.split([':', '-']).collect();
    let real =
        |part: &&str| (1..=2).contains(&part.len()) && part.chars().all(|c| c.is_ascii_hexdigit());
    (parts.len() == 6 && parts.iter().all(real)).then(|| {
        let parts = parts.iter().map(|part| format!("{part:0>2}").to_lowercase());
        parts.collect::<Vec<_>>().join(":")
    })
}

fn read_cards(known: &str) -> BTreeMap<IpAddr, String> {
    let read = |line: &str| {
        let mut words = line.split_whitespace();
        // A Mac starts with a name, or `?`, and has brackets around the address.
        let address: Ipv4Addr =
            words.by_ref().take(2).find_map(|word| word.trim_matches(['(', ')']).parse().ok())?;
        let card = words.find_map(card)?;
        let real = address.is_private()
            && !["00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff"].contains(&card.as_str());
        real.then_some((address.into(), card))
    };
    known.lines().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_who_points_to_whom() {
        let mut packet = question("_hue._tcp.local");
        packet[7] = 1;
        // The name again, by where it was, then a pointer to "Desk" at the same place.
        packet.extend([0xc0, 12, 0, 12, 0, 1, 0, 0, 0, 9, 0, 7, 4]);
        packet.extend(b"Desk");
        packet.extend([0xc0, 12]);
        let found = pointers(&packet).unwrap();
        assert_eq!(found, [("_hue._tcp.local".into(), "Desk._hue._tcp.local".into())]);
        for cut in 0..packet.len() {
            assert_eq!(pointers(&packet[..cut]), None);
        }
        let circle = [&[0u8, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0][..], &[0xc0, 12]].concat();
        assert_eq!(pointers(&circle), None);
    }

    #[test]
    fn stays_inside_the_network() {
        let around = |bits| {
            let all: Vec<_> = neighbours("10.0.3.70".parse().unwrap(), bits).collect();
            (all[0].to_string(), all.last().unwrap().to_string())
        };
        assert_eq!(around(16), ("10.0.3.1".into(), "10.0.3.254".into()));
        assert_eq!(around(26), ("10.0.3.65".into(), "10.0.3.126".into()));
    }

    #[test]
    fn reads_cards_from_every_system() {
        let linux = "IP address  HW type  Flags  HW address  Mask  Device\n\
                     192.168.1.7  0x1  0x2  aa:bb:cc:dd:ee:ff  *  eth0\n\
                     192.168.1.8  0x1  0x0  00:00:00:00:00:00  *  eth0";
        let windows = "Interface: 192.168.1.2 --- 0x5\n  192.168.1.7   AA-BB-CC-DD-EE-FF   dynamic\n\
                       192.168.1.255   ff-ff-ff-ff-ff-ff   static\n  224.0.0.22  01-00-5e-00-00-16  static";
        let mac = "? (192.168.1.7) at aa:bb:cc:dd:ee:ff on en0 ifscope [ethernet]\n\
                   ? (192.168.1.8) at (incomplete) on en0 ifscope [ethernet]\n\
                   ? (192.168.1.255) at ff:ff:ff:ff:ff:ff on en0 ifscope [ethernet]\n\
                   ? (224.0.0.251) at 1:0:5e:0:0:fb on en0 ifscope permanent [ethernet]";
        for text in [linux, windows, mac] {
            let found = read_cards(text);
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[&"192.168.1.7".parse::<IpAddr>().unwrap()], "aa:bb:cc:dd:ee:ff");
        }
        assert_eq!(card("a:4e:0:12:3:ff").as_deref(), Some("0a:4e:00:12:03:ff"));
        assert_eq!(card("(incomplete)"), None);
    }
}
