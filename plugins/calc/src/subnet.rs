//! IPv4 / CIDR subnet calculator, mask conversions, containment checks,
//! and IPv4 representation conversions using pure `std::net::Ipv4Addr`.

use std::net::Ipv4Addr;

use crate::eval::CalcRow;
use crate::format::group_digits;
use crate::normalize::{fold_yo, has_cyrillic, normalize_spaces, ru_to_en_layout};

/// Evaluates IPv4 / CIDR queries.
/// Bare IPv4 addresses (like `192.168.1.1`) return an empty vec to avoid false positives.
pub fn eval_subnet(query: &str) -> Vec<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Standalone prefix `/0`..=`/32`
    if let Some(row) = try_standalone_prefix(&trimmed) {
        return vec![row];
    }

    // 2. Reverse mask: `mask 255.255.252.0` / `маска 255.255.252.0` / `ьфык 255.255.252.0`
    if let Some(row) = try_reverse_mask(&trimmed) {
        return vec![row];
    }

    // 3. Containment check: `192.168.1.50 in 192.168.1.0/26` / `в` / `шт`
    if let Some(row) = try_containment(&trimmed) {
        return vec![row];
    }

    // 4. IP conversion: `192.168.1.1 to bin` / `to hex` / `to int`
    if let Some(row) = try_ip_conversion(&trimmed) {
        return vec![row];
    }

    // 5. CIDR block: `192.168.1.10/24`
    if let Some(rows) = try_cidr_block(&trimmed) {
        return rows;
    }

    Vec::new()
}

fn prefix_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        !0u32 << (32 - prefix)
    }
}

fn usable_hosts_desc(prefix: u8) -> String {
    match prefix {
        32 => "1 host".to_owned(),
        31 => "2 hosts (point-to-point)".to_owned(),
        p => {
            let total = 1u64 << (32 - p);
            let usable = total - 2;
            format!("{} usable hosts", group_digits(&usable.to_string()))
        }
    }
}

fn ip_scope_label(ip: Ipv4Addr) -> &'static str {
    let o = ip.octets();
    if ip.is_private() {
        "private"
    } else if ip.is_loopback() {
        "loopback"
    } else if ip.is_link_local() {
        "link-local"
    } else if o[0] == 100 && (64..=127).contains(&o[1]) {
        "CGNAT"
    } else if ip.is_multicast() {
        "multicast"
    } else if ip.is_unspecified() {
        "unspecified"
    } else if ip.is_broadcast() {
        "broadcast"
    } else {
        "public"
    }
}

fn parse_mask_prefix(s: &str) -> Option<u8> {
    let ip = s.parse::<Ipv4Addr>().ok()?;
    let m = u32::from(ip);
    // A valid IPv4 subnet mask must have contiguous leading 1s followed by trailing 0s.
    if m.leading_ones() + m.trailing_zeros() != 32 {
        return None;
    }
    Some(m.leading_ones() as u8)
}

fn parse_cidr(s: &str) -> Option<(Ipv4Addr, u8)> {
    if let Some((ip_str, rhs)) = s.split_once('/') {
        let ip = ip_str.trim().parse::<Ipv4Addr>().ok()?;
        let rhs = rhs.trim();
        if let Ok(prefix) = rhs.parse::<u8>() {
            return (prefix <= 32).then_some((ip, prefix));
        }
        let prefix = parse_mask_prefix(rhs)?;
        return Some((ip, prefix));
    }

    let (ip_str, mask_str) = s.split_once(' ')?;
    let ip = ip_str.trim().parse::<Ipv4Addr>().ok()?;
    let prefix = parse_mask_prefix(mask_str.trim())?;
    Some((ip, prefix))
}

fn try_cidr_block(s: &str) -> Option<Vec<CalcRow>> {
    let (ip, prefix) = parse_cidr(s)?;
    let mask_u32 = prefix_mask(prefix);
    let wildcard_u32 = !mask_u32;
    let net_u32 = u32::from(ip) & mask_u32;
    let bcast_u32 = net_u32 | wildcard_u32;

    let net = Ipv4Addr::from(net_u32);
    let bcast = Ipv4Addr::from(bcast_u32);
    let mask = Ipv4Addr::from(mask_u32);
    let wildcard = Ipv4Addr::from(wildcard_u32);
    let total_addrs = 1u64 << (32 - prefix);
    let scope = ip_scope_label(ip);

    let (host_title, host_sub) = match prefix {
        32 => (ip.to_string(), format!("1 host · /32 · {scope}")),
        31 => (
            format!("{net} - {bcast}"),
            format!("2 hosts (point-to-point) · /31 · {scope}"),
        ),
        _ => {
            let first = Ipv4Addr::from(net_u32 + 1);
            let last = Ipv4Addr::from(bcast_u32 - 1);
            (
                format!("{first} - {last}"),
                format!("{} · /{prefix} · {scope}", usable_hosts_desc(prefix)),
            )
        }
    };

    let addr_word = if total_addrs == 1 {
        "1 address".to_owned()
    } else {
        format!("{} addresses", group_digits(&total_addrs.to_string()))
    };

    Some(vec![
        CalcRow {
            id: "calc:subnet:hosts".to_owned(),
            title: host_title.clone(),
            subtitle: host_sub,
            copy_text: host_title,
            fill_text: None,
        },
        CalcRow {
            id: "calc:subnet:net".to_owned(),
            title: format!("{net} / {bcast}"),
            subtitle: "Network · Broadcast".to_owned(),
            copy_text: net.to_string(),
            fill_text: None,
        },
        CalcRow {
            id: "calc:subnet:mask".to_owned(),
            title: mask.to_string(),
            subtitle: format!("Mask · Wildcard {wildcard} · {addr_word}"),
            copy_text: mask.to_string(),
            fill_text: None,
        },
    ])
}

fn try_standalone_prefix(s: &str) -> Option<CalcRow> {
    let rest = s.strip_prefix('/')?.trim_start();
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = rest.parse::<u8>().ok()?;
    if prefix > 32 {
        return None;
    }
    let mask_u32 = prefix_mask(prefix);
    let mask = Ipv4Addr::from(mask_u32);
    let wildcard = Ipv4Addr::from(!mask_u32);
    Some(CalcRow {
        id: "calc:subnet:prefix".to_owned(),
        title: mask.to_string(),
        subtitle: format!("/{prefix} · {} · Wildcard {wildcard}", usable_hosts_desc(prefix)),
        copy_text: mask.to_string(),
        fill_text: None,
    })
}

fn try_reverse_mask(s: &str) -> Option<CalcRow> {
    let (kw, rest) = s.split_once(' ')?;
    let kw_lower: String = kw.chars().flat_map(char::to_lowercase).collect();
    let kw_mapped = if has_cyrillic(&kw_lower) {
        ru_to_en_layout(&kw_lower)
    } else {
        kw_lower.clone()
    };

    let is_mask_kw = matches!(kw_lower.as_str(), "mask" | "маска" | "ьфылу" | "ьфык")
        || matches!(kw_mapped.as_str(), "mask" | "maske");
    if !is_mask_kw {
        return None;
    }

    let ip = rest.trim().parse::<Ipv4Addr>().ok()?;
    let prefix = parse_mask_prefix(rest.trim())?;
    let m = u32::from(ip);
    let wildcard = Ipv4Addr::from(!m);
    let title = format!("/{prefix}");
    Some(CalcRow {
        id: "calc:subnet:rev_mask".to_owned(),
        title: title.clone(),
        subtitle: format!("{ip} · {} · Wildcard {wildcard}", usable_hosts_desc(prefix)),
        copy_text: title,
        fill_text: None,
    })
}

fn try_containment(s: &str) -> Option<CalcRow> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let mut split: Option<(&str, &str)> = None;
    for sep in [" in ", " в ", " шт "] {
        if let Some(parts) = lower.split_once(sep) {
            split = Some(parts);
            break;
        }
    }
    let (lhs, rhs) = split?;
    let ip = lhs.trim().parse::<Ipv4Addr>().ok()?;
    let (net_ip, prefix) = parse_cidr(rhs.trim())?;

    let mask_u32 = prefix_mask(prefix);
    let net_u32 = u32::from(net_ip) & mask_u32;
    let bcast_u32 = net_u32 | !mask_u32;
    let inside = (u32::from(ip) & mask_u32) == net_u32;

    let net = Ipv4Addr::from(net_u32);
    let bcast = Ipv4Addr::from(bcast_u32);
    let range = match prefix {
        32 => format!("host {net}"),
        31 => format!("hosts {net} - {bcast}"),
        _ => format!(
            "hosts {} - {}",
            Ipv4Addr::from(net_u32 + 1),
            Ipv4Addr::from(bcast_u32 - 1)
        ),
    };

    let title = if inside {
        "Yes (in subnet)".to_owned()
    } else {
        "No (outside subnet)".to_owned()
    };

    Some(CalcRow {
        id: "calc:subnet:contains".to_owned(),
        title: title.clone(),
        subtitle: format!("{ip} vs {net}/{prefix} · {range}"),
        copy_text: title,
        fill_text: None,
    })
}

fn try_ip_conversion(s: &str) -> Option<CalcRow> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);

    let mut split: Option<(&str, &str)> = None;
    for sep in [" to ", " in ", " as ", "->", "=>", "→", " в ", " ещ ", " шт "] {
        if let Some(parts) = lower.split_once(sep) {
            split = Some(parts);
            break;
        }
    }
    let (lhs, rhs) = split?;
    let ip = lhs.trim().parse::<Ipv4Addr>().ok()?;
    let target_raw = rhs.trim();
    let target_mapped = if has_cyrillic(target_raw) {
        ru_to_en_layout(target_raw)
    } else {
        target_raw.to_owned()
    };

    let u = u32::from(ip);
    let o = ip.octets();

    let kind = if matches!(target_raw, "bin" | "binary" | "2")
        || target_raw.starts_with("двоичн")
        || matches!(target_mapped.as_str(), "bin" | "binary")
    {
        "bin"
    } else if matches!(target_raw, "hex" | "hexadecimal" | "16" | "хекс" | "гекс")
        || target_raw.starts_with("шестнадцатеричн")
        || matches!(target_mapped.as_str(), "hex")
    {
        "hex"
    } else if matches!(
        target_raw,
        "int" | "uint" | "u32" | "dec" | "decimal" | "10" | "число" | "дек"
    ) || target_raw.starts_with("десятичн")
        || matches!(target_mapped.as_str(), "int" | "dec" | "u32")
    {
        "int"
    } else {
        return None;
    };

    match kind {
        "bin" => {
            let bin = format!("{:08b}.{:08b}.{:08b}.{:08b}", o[0], o[1], o[2], o[3]);
            Some(CalcRow {
                id: "calc:subnet:bin".to_owned(),
                title: bin.clone(),
                subtitle: format!("{ip} · 0x{u:08X} · {u}"),
                copy_text: bin,
                fill_text: None,
            })
        }
        "hex" => {
            let hex = format!("0x{u:08X}");
            Some(CalcRow {
                id: "calc:subnet:hex".to_owned(),
                title: hex.clone(),
                subtitle: format!("{ip} · {u}"),
                copy_text: hex.clone(),
                fill_text: Some(hex),
            })
        }
        "int" => {
            let int_str = u.to_string();
            Some(CalcRow {
                id: "calc:subnet:int".to_owned(),
                title: int_str.clone(),
                subtitle: format!("{ip} · 0x{u:08X}"),
                copy_text: int_str.clone(),
                fill_text: Some(int_str),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_spacing_and_mask_variants() {
        for q in [
            "192.168.1.10/24",
            "192.168.1.10 /24",
            "192.168.1.10 / 24",
            "192.168.1.10/ 24",
            "192.168.1.10 255.255.255.0",
            "192.168.1.10/255.255.255.0",
            "192.168.1.10 / 255.255.255.0",
        ] {
            let rows = eval_subnet(q);
            assert_eq!(rows.len(), 3, "query {q:?}");
            assert_eq!(rows[0].title, "192.168.1.1 - 192.168.1.254", "query {q:?}");
            assert_eq!(rows[2].title, "255.255.255.0", "query {q:?}");
        }

        // Bare IP and non-contiguous second IP must not match.
        assert_eq!(eval_subnet("192.168.1.1"), Vec::new());
        assert_eq!(eval_subnet("192.168.1.1 192.168.1.2"), Vec::new());
        assert_eq!(eval_subnet("192.168.1.1/192.168.1.2"), Vec::new());
    }

    #[test]
    fn standalone_prefix_containment_and_arrow_conversions() {
        assert_eq!(eval_subnet("/ 24")[0].title, "255.255.255.0");
        assert_eq!(
            eval_subnet("192.168.1.50 in 192.168.1.0 / 26")[0].title,
            "Yes (in subnet)"
        );
        assert_eq!(
            eval_subnet("192.168.1.50 in 192.168.1.0 255.255.255.192")[0].title,
            "Yes (in subnet)"
        );
        assert_eq!(
            eval_subnet("192.168.1.1->bin")[0].title,
            "11000000.10101000.00000001.00000001"
        );
        assert_eq!(eval_subnet("192.168.1.1=>hex")[0].title, "0xC0A80101");
        assert_eq!(eval_subnet("192.168.1.1->int")[0].title, "3232235777");
    }
}
