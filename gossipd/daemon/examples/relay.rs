//! A bare relay without TLS, for tests/netsim.sh: `relay <ip:port>`.

#[tokio::main]
async fn main() {
    use iroh_relay::server::{RelayConfig, Server, ServerConfig};
    let addr: std::net::SocketAddr = std::env::args().nth(1).expect("ip:port").parse().expect("ip:port");
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(addr));
    let _server = Server::spawn(config).await.expect("relay");
    println!("up");
    std::future::pending::<()>().await
}
