use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const DNS_CACHE_TTL: Duration = Duration::from_secs(300);
const DNS_CACHE_MAX_HOSTS: usize = 512;

type DnsCacheEntry = (Arc<[SocketAddr]>, Instant);
type DnsCacheMap = HashMap<Box<str>, DnsCacheEntry>;

/// Zero-Vec-allocation iterator over a cached `Arc<[SocketAddr]>`.
struct ArcSliceIter {
    addrs: Arc<[SocketAddr]>,
    idx: usize,
}

impl Iterator for ArcSliceIter {
    type Item = SocketAddr;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let item = *self.addrs.get(self.idx)?;
        self.idx += 1;
        Some(item)
    }
}

/// Zero-dependency caching DNS resolver that eliminates blocking `getaddrinfo` overhead on every
/// new upstream connection and defends against DNS-rebinding SSRF for public discovered instances.
pub struct CachingDnsResolver {
    cache: Arc<RwLock<DnsCacheMap>>,
    allowed_private_hosts: Arc<HashSet<String>>,
}

impl CachingDnsResolver {
    pub fn new(allowed_private_hosts: HashSet<String>) -> Self {
        let normalized = allowed_private_hosts
            .into_iter()
            .map(|h| {
                h.trim()
                    .trim_matches(|c| c == '[' || c == ']')
                    .trim_end_matches('.')
                    .to_ascii_lowercase()
            })
            .filter(|h| !h.is_empty())
            .collect();
        Self {
            cache: Arc::new(RwLock::new(HashMap::with_capacity(128))),
            allowed_private_hosts: Arc::new(normalized),
        }
    }
}

impl Resolve for CachingDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let raw = name.as_str();
        let trimmed = raw.trim_end_matches('.');
        let host: Cow<'_, str> = if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(trimmed.to_ascii_lowercase())
        } else {
            Cow::Borrowed(trimmed)
        };

        // Fast zero-alloc cache HIT check before spawning async lookup.
        {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some((addrs, expires_at)) = guard.get(host.as_ref()) {
                if *expires_at > Instant::now() {
                    let iter: Addrs = Box::new(ArcSliceIter {
                        addrs: Arc::clone(addrs),
                        idx: 0,
                    });
                    return Box::pin(async move { Ok(iter) });
                }
            }
        }

        let host_owned = host.into_owned();
        let cache = Arc::clone(&self.cache);
        let allowed_private = Arc::clone(&self.allowed_private_hosts);

        Box::pin(async move {
            let allow_private = allowed_private.contains(&host_owned);
            let resolved = tokio::net::lookup_host((host_owned.as_str(), 0)).await?;
            let filtered: Vec<SocketAddr> = resolved
                .filter(|sa| allow_private || is_global_ip(sa.ip()))
                .collect();

            if filtered.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "resolved address blocked by SSRF policy",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }

            let shared: Arc<[SocketAddr]> = Arc::from(filtered.as_slice());
            {
                let mut guard = cache.write().unwrap_or_else(|e| e.into_inner());
                let write_now = Instant::now();
                if guard.len() >= DNS_CACHE_MAX_HOSTS {
                    guard.retain(|_, (_, exp)| *exp > write_now);
                    if guard.len() >= DNS_CACHE_MAX_HOSTS {
                        guard.clear();
                    }
                }
                guard.insert(
                    host_owned.into_boxed_str(),
                    (Arc::clone(&shared), write_now + DNS_CACHE_TTL),
                );
            }

            let iter: Addrs = Box::new(ArcSliceIter {
                addrs: shared,
                idx: 0,
            });
            Ok(iter)
        })
    }
}

/// Returns `true` only if `ip` is a globally routable public IP address.
///
/// Rejects IPv4 loopback, RFC1918 private, link-local / cloud IMDS (`169.254.0.0/16`),
/// CGNAT (`100.64.0.0/10`), multicast, unspecified, broadcast, documentation, benchmarking,
/// reserved ranges, and for IPv6 requires IANA Global Unicast `2000::/3` (explicitly rejecting
/// NAT64 `64:ff9b::/96`, SIIT `::ffff:0:0:0/96`, IPv4-compatible `::/96`, ULA `fc00::/7`,
/// link-local `fe80::/10`, site-local `fec0::/10`, 6to4 `2002::/16`, Teredo `2001::/32`,
/// documentation `2001:db8::/32`, benchmarking `2001:2::/48`, and ORCHID `2001:10::/28` / `2001:20::/28`).
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_ipv4(v4),
        IpAddr::V6(v6) => is_global_ipv6(v6),
    }
}

fn is_global_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
    {
        return false;
    }
    // 0.0.0.0/8 ("this network")
    if o[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 (Shared Address Space / CGNAT)
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 (reserved for future use)
    if o[0] >= 240 {
        return false;
    }
    true
}

fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_global_ipv4(v4);
    }
    let segs = ip.segments();
    // Only allow IANA Global Unicast (2000::/3). Automatically blocks loopback (::1),
    // unspecified (::), IPv4-compatible (::/96), SIIT (::ffff:0:0:0/96), Discard (100::/64),
    // NAT64 (64:ff9b::/96, 64:ff9b:1::/48), ULA (fc00::/7), link-local (fe80::/10),
    // deprecated site-local (fec0::/10), and multicast (ff00::/8).
    if (segs[0] & 0xe000) != 0x2000 {
        return false;
    }
    // Reject 2002::/16 (6to4 — can embed arbitrary IPv4 private/IMDS addresses)
    if segs[0] == 0x2002 {
        return false;
    }
    // Reject special-purpose blocks inside 2001::/16:
    // - 2001:0000::/32 (Teredo)
    // - 2001:0002:0000::/48 (Benchmarking)
    // - 2001:0010::/28 & 2001:0020::/28 (ORCHID / ORCHIDv2)
    // - 2001:0db8::/32 (Documentation)
    if segs[0] == 0x2001
        && (segs[1] == 0x0000
            || segs[1] == 0x0db8
            || (segs[1] == 0x0002 && segs[2] == 0x0000)
            || (segs[1] & 0xfff0) == 0x0010
            || (segs[1] & 0xfff0) == 0x0020)
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_loopback_imds_cgnat_nat64_6to4_and_allows_global_ips() {
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "240.0.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:0:127.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::10.0.0.1",
            "100::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "2002:a9fe:a9fe::1",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(!is_global_ip(ip), "expected {} to be blocked", blocked);
        }

        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.128.0.1",
            "::ffff:1.1.1.1",
            "2606:4700:4700::1111",
            "2a01:4f8:1c1c:8fc2::1",
        ] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(is_global_ip(ip), "expected {} to be allowed", allowed);
        }
    }

    #[tokio::test]
    async fn resolver_blocks_localhost_by_default_and_caches_allowed_custom_hosts() {
        let strict = CachingDnsResolver::new(HashSet::new());
        let name: Name = "localhost".parse().unwrap();
        let err = strict
            .resolve(name)
            .await
            .err()
            .expect("localhost must be blocked");
        assert!(err.to_string().contains("SSRF"));

        // Case-insensitive + trailing dot normalization when localhost is explicitly allowed
        let permissive = CachingDnsResolver::new(HashSet::from(["LocalHost.".to_string()]));
        let name1: Name = "LOCALHOST.".parse().unwrap();
        let addrs1: Vec<SocketAddr> = permissive.resolve(name1).await.unwrap().collect();
        assert!(!addrs1.is_empty());

        // Second lookup hits in-memory DNS cache cleanly
        let name2: Name = "localhost".parse().unwrap();
        let addrs2: Vec<SocketAddr> = permissive.resolve(name2).await.unwrap().collect();
        assert_eq!(addrs1, addrs2);
    }
}
