use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;

use futures_lite::StreamExt;
use iroh::endpoint::{presets, RelayMode};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayUrl, SecretKey, TransportAddr};
use iroh_mainline_address_lookup::DhtAddressLookup;
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};

use crate::peer::ensure_peer;
use crate::rpc::TransportCfg;
use crate::state::{PeerCmd, Shared};
use crate::store::Store;

pub const ALPN: &[u8] = b"gossip/0";

pub async fn build_endpoint(
    iroh_secret: &[u8; 32],
    transport: &TransportCfg,
    saved_binds: &[SocketAddr],
) -> Result<(Endpoint, Option<MdnsAddressLookup>), String> {
    let quic = iroh::endpoint::QuicTransportConfig::builder()
        .keep_alive_interval(std::time::Duration::from_secs(3))
        .max_idle_timeout(Some(
            std::time::Duration::from_secs(10)
                .try_into()
                .expect("10s fits an idle timeout"),
        ))
        .build();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(iroh_secret))
        .alpns(vec![ALPN.to_vec(), iroh_blobs::protocol::ALPN.to_vec()])
        .transport_config(quic)
        .relay_mode(relay_mode(transport)?);

    if let Ok(bind) = std::env::var("GOSSIPD_BIND") {
        let addr: SocketAddr = bind
            .parse()
            .map_err(|e| format!("GOSSIPD_BIND {bind:?}: {e}"))?;
        builder = builder
            .bind_addr(addr)
            .map_err(|e| format!("GOSSIPD_BIND {bind:?}: {e}"))?;
    } else {
        for &addr in saved_binds {
            // Taken: any port will do for now, and the next start tries again.
            // ponytail: someone grabbing it between this check and the bind
            // below makes this start fail; retry the bind if that ever shows up.
            if UdpSocket::bind(addr).is_ok() {
                builder = builder.bind_addr(addr).map_err(|e| format!("bind {addr}: {e}"))?;
            } else {
                tracing::warn!("port {} is taken, using another one for now", addr.port());
            }
        }
    }

    let discovery = std::env::var("GOSSIPD_NO_DISCOVERY").is_err();
    if discovery {
        use iroh::address_lookup::AddrFilter;
        let publish = if transport.uses_relays() { AddrFilter::unfiltered() } else { AddrFilter::ip_only() };
        builder = builder.address_lookup(DhtAddressLookup::builder().addr_filter(publish));
    }

    let endpoint = builder
        .bind()
        .await
        .map_err(|e| format!("bind failed: {e}"))?;

    let mdns = if discovery {
        let mdns = MdnsAddressLookup::builder()
            .build(endpoint.id())
            .map_err(|e| format!("mdns: {e}"))?;
        endpoint
            .address_lookup()
            .map_err(|e| format!("address lookup: {e}"))?
            .add(mdns.clone());
        Some(mdns)
    } else {
        None
    };
    Ok((endpoint, mdns))
}

const PORT_KEYS: [&str; 2] = ["port_v4", "port_v6"];

/// Contacts know us by the port in our ticket, so every start asks for the
/// ports of the first one.
pub fn saved_binds(store: &Store) -> Vec<SocketAddr> {
    let any: [std::net::IpAddr; 2] = [Ipv4Addr::UNSPECIFIED.into(), Ipv6Addr::UNSPECIFIED.into()];
    PORT_KEYS
        .iter()
        .zip(any)
        .filter_map(|(key, ip)| Some(SocketAddr::new(ip, store.meta_get(key)?.parse().ok()?)))
        .collect()
}

/// Never replaces a saved port: tickets out there still name it.
pub fn save_ports(store: &Store, endpoint: &Endpoint) {
    if std::env::var_os("GOSSIPD_BIND").is_some() {
        return;
    }
    for addr in endpoint.bound_sockets() {
        let key = PORT_KEYS[usize::from(addr.is_ipv6())];
        if store.meta_get(key).is_none() {
            store.meta_set(key, &addr.port().to_string());
        }
    }
}

/// Close reason for someone who isn't a contact.
pub const UNKNOWN_PEER: &[u8] = b"unknown peer";

pub fn spawn_accept_loop(shared: Arc<Shared>) {
    tokio::spawn(async move {
        while let Some(incoming) = shared.endpoint.accept().await {
            let shared = shared.clone();
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                let remote = *conn.remote_id().as_bytes();
                let contact = {
                    let store = shared.store.lock().unwrap();
                    store
                        .contacts()
                        .into_iter()
                        .find(|c| c.endpoint_id == remote)
                };
                match contact {
                    Some(c) => {
                        *shared.inbound_seen.lock().unwrap() = true;
                        if conn.alpn() == iroh_blobs::protocol::ALPN {
                            use iroh::protocol::ProtocolHandler;
                            let id = conn.stable_id() as u64;
                            shared.blob_conns.lock().unwrap().insert(id, c.id.clone());
                            shared.blobs_proto.accept(conn).await.ok();
                            shared.blob_conns.lock().unwrap().remove(&id);
                        } else {
                            let tx = ensure_peer(&shared, &c.id);
                            tx.send(PeerCmd::Inbound(conn)).ok();
                        }
                    }
                    None => {
                        tracing::warn!("closing connection from unknown endpoint");
                        conn.close(0u32.into(), UNKNOWN_PEER);
                    }
                }
            });
        }
    });
}

pub fn spawn_discovery_nudges(shared: Arc<Shared>, mdns: MdnsAddressLookup) {
    tokio::spawn(async move {
        let mut events = mdns.subscribe().await;
        while let Some(event) = events.next().await {
            if let DiscoveryEvent::Discovered { endpoint_info, .. } = event {
                let seen = *endpoint_info.endpoint_id.as_bytes();
                let contact = {
                    let store = shared.store.lock().unwrap();
                    store.contacts().into_iter().find(|c| c.endpoint_id == seen)
                };
                if let Some(c) = contact {
                    tracing::debug!(peer = %c.id, "discovery evidence, nudging");
                    ensure_peer(&shared, &c.id).send(PeerCmd::Nudge).ok();
                }
            }
        }
    });
}

/// The relays to use. `public` stands for the ones iroh's makers run.
fn relay_mode(transport: &TransportCfg) -> Result<RelayMode, String> {
    if !transport.uses_relays() {
        return Ok(RelayMode::Disabled);
    }
    let map = RelayMap::empty();
    for url in &transport.relay_urls {
        if url == "public" {
            map.extend(&RelayMode::Default.relay_map());
        } else {
            let url = relay_url(url)
                .ok_or(format!("bad relay {url:?}: use \"public\" or an http(s):// address"))?;
            map.extend(&url.into());
        }
    }
    Ok(RelayMode::Custom(map))
}

/// `host:port` would parse as a URL too, with the host as its scheme.
fn relay_url(s: &str) -> Option<RelayUrl> {
    let url: RelayUrl = s.parse().ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

/// Where others can reach us, for our ticket: `ip:port`, or a relay's URL
/// (which versions without relay support skip).
pub fn own_addrs(endpoint: &Endpoint, advertised: &[String]) -> Vec<String> {
    let addr = endpoint.addr();
    let mut addrs: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
    addrs.extend(addr.relay_urls().map(|u| u.to_string()));
    for a in advertised {
        if !addrs.contains(a) {
            addrs.push(a.clone());
        }
    }
    addrs
}

pub fn has_relay(addrs: &[String]) -> bool {
    addrs.iter().any(|a| relay_url(a).is_some())
}

pub fn endpoint_addr(endpoint_id: &[u8; 32], addrs: &[String]) -> Result<EndpointAddr, String> {
    let id = EndpointId::from_bytes(endpoint_id).map_err(|e| format!("bad endpoint id: {e}"))?;
    let addrs = addrs.iter().filter_map(|a| match a.parse::<SocketAddr>() {
        Ok(ip) => Some(TransportAddr::Ip(ip)),
        Err(_) => relay_url(a).map(TransportAddr::Relay),
    });
    Ok(EndpointAddr::from_parts(id, addrs))
}

/// How we reach a contact right now: "direct", or through a "relay".
pub fn path_kind(conn: &iroh::endpoint::Connection) -> &'static str {
    let paths = conn.paths();
    match paths.iter().find(|p| p.is_selected()) {
        Some(p) if p.is_relay() => "relay",
        _ => "direct",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(allow_relays: bool, urls: &[&str]) -> Result<RelayMode, String> {
        let relay_urls = urls.iter().map(|u| u.to_string()).collect();
        relay_mode(&TransportCfg { allow_relays, relay_urls, ..Default::default() })
    }

    #[test]
    fn relays_are_opt_in_and_typos_are_errors() {
        assert_eq!(mode(false, &["public"]), Ok(RelayMode::Disabled));
        assert_eq!(mode(true, &[]), Ok(RelayMode::Disabled));
        let public = RelayMode::Default.relay_map().len();
        assert!(public > 0);
        assert_eq!(mode(true, &["public"]).unwrap().relay_map().len(), public);
        assert_eq!(mode(true, &["public", "https://r.example"]).unwrap().relay_map().len(), public + 1);
        for typo in ["pubic", "r.example", "r.example:443", "ftp://r.example"] {
            assert!(mode(true, &[typo]).unwrap_err().contains(typo), "{typo}");
        }
    }

    #[test]
    fn contact_addresses_are_ips_and_relays() {
        let id = SecretKey::from_bytes(&[3; 32]).public();
        let addrs = ["10.0.0.1:7000", "https://r.example/", "host.example:7000", "junk"].map(String::from);
        let got = endpoint_addr(id.as_bytes(), &addrs).unwrap();
        assert_eq!(got.ip_addrs().count(), 1);
        assert_eq!(got.relay_urls().count(), 1);
        assert_eq!(got.addrs.len(), 2);
    }
}
