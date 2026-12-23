//! `public_only` requests go to any host a message names (a bot card's picture, a GIF): they must not
//! reach this machine or its network, also not by a redirect or a name that points inside.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};

use crate::trace::{TimedConnectLayer, TimedResolver};

const MAX_REDIRECTS: usize = 5;

/// Whether `address` is on the public internet: not loopback, private, link-local, unique-local,
/// shared, benchmarking, IETF protocol, reserved, multicast or unspecified. A NAT64 address is
/// judged by the IPv4 address in it.
pub(crate) fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                // Reserved 240.0.0.0/4 (RFC 1112), broadcast included.
                || a >= 240
                // Shared address space (RFC 6598).
                || (a == 100 && (64..128).contains(&b))
                // Benchmarking (RFC 2544).
                || (a == 198 && (b == 18 || b == 19))
                // IETF protocol assignments (RFC 6890).
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_public_address(IpAddr::V4(v4)),
            None => {
                let [first, second, middle @ .., high, low] = v6.segments();
                // NAT64 (RFC 6052): what a name resolves to on a network with IPv6 only.
                if (first, second, middle) == (0x64, 0xff9b, [0; 4]) {
                    let [a, b] = high.to_be_bytes();
                    let [c, d] = low.to_be_bytes();
                    return is_public_address(IpAddr::from([a, b, c, d]));
                }
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    // Unique local fc00::/7 and link-local fe80::/10.
                    || (first & 0xfe00) == 0xfc00
                    || (first & 0xffc0) == 0xfe80
                    // Local-use NAT64 (RFC 8215) and the rest of that block.
                    || (first == 0x64 && second == 0xff9b))
            }
        },
    }
}

/// Where a `public_only` request may go: `https` to a domain name. An address literal skips the
/// resolver, so it is refused here.
pub(crate) fn is_public_target(url: &reqwest::Url) -> bool {
    url.scheme() == "https" && url.domain().is_some()
}

/// The system resolver, keeping only public addresses.
pub(crate) struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = TimedResolver.resolve(name);
        Box::pin(async move {
            let public: Vec<_> = lookup
                .await?
                .filter(|address| is_public_address(address.ip()))
                .collect();
            if public.is_empty() {
                return Err("the host has no public address".into());
            }
            let addrs: Addrs = Box::new(public.into_iter());
            Ok(addrs)
        })
    }
}

fn redirect(attempt: Attempt) -> reqwest::redirect::Action {
    if attempt.previous().len() > MAX_REDIRECTS {
        attempt.error("too many redirects")
    } else if is_public_target(attempt.url()) {
        attempt.follow()
    } else {
        attempt.error("redirect to a host that is not public")
    }
}

/// The client of `public_only` requests. `resolver` is [`PublicResolver`] but in tests.
/// It ignores `HTTPS_PROXY` and the like: a proxy resolves the name of the target itself, past the
/// address check.
pub(crate) fn public_client<R: Resolve + 'static>(
    timeout: Duration,
    resolver: R,
) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(crate::native::CONNECT_TIMEOUT.min(timeout))
        .dns_resolver(Arc::new(resolver))
        .connector_layer(TimedConnectLayer)
        .redirect(Policy::custom(redirect))
        .no_proxy()
        .build()
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn only_public_addresses_are_public() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "198.18.0.1",
            "198.19.255.1",
            "192.0.0.8",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "64:ff9b::a00:5",
            "64:ff9b::7f00:1",
            "64:ff9b:1::808:808",
        ] {
            assert!(!is_public_address(address.parse().unwrap()), "{address}");
        }
        for address in [
            "93.184.215.14",
            "8.8.8.8",
            "198.20.0.1",
            "2606:4700::1111",
            "64:ff9b::808:808",
        ] {
            assert!(is_public_address(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn public_requests_go_to_https_names_only() {
        for (url, allowed) in [
            ("https://cdn.example.com/a.png", true),
            ("http://cdn.example.com/a.png", false),
            ("https://127.0.0.1/a.png", false),
            ("https://[::1]/a.png", false),
        ] {
            let url = reqwest::Url::parse(url).unwrap();
            assert_eq!(is_public_target(&url), allowed, "{url}");
        }
    }

    /// `public.test` is the mock on this machine; every other name resolves as in the app.
    struct Pinned(SocketAddr);

    impl Resolve for Pinned {
        fn resolve(&self, name: Name) -> Resolving {
            if name.as_str() == "public.test" {
                let addrs: Addrs = Box::new(std::iter::once(self.0));
                return Box::pin(async move { Ok(addrs) });
            }
            PublicResolver.resolve(name)
        }
    }

    /// A mock that answers every request with a redirect to `location`, and counts them.
    async fn redirecting(
        location: impl Fn(SocketAddr) -> String,
    ) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let location = location(addr);
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut head = vec![0; 4096];
                let _ = socket.read(&mut head).await;
                let answer = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        (addr, count)
    }

    #[tokio::test]
    async fn a_redirect_inside_is_refused() {
        for location in [
            (|addr: SocketAddr| format!("http://127.0.0.1:{}/meta", addr.port()))
                as fn(SocketAddr) -> String,
            |_| "https://169.254.169.254/latest/meta-data".to_owned(),
            |addr| format!("https://localhost:{}/meta", addr.port()),
        ] {
            let (addr, count) = redirecting(location).await;
            let client = public_client(Duration::from_secs(5), Pinned(addr)).unwrap();
            let url = format!("http://public.test:{}/a.png", addr.port());
            let answer = client.get(&url).send().await;
            assert!(answer.is_err(), "{answer:?}");
            assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn a_name_with_only_inside_addresses_is_not_reached() {
        let client = public_client(Duration::from_secs(5), PublicResolver).unwrap();
        assert!(client.get("https://localhost/a.png").send().await.is_err());
    }
}
