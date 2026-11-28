//! Test against a **really deployed** relay (for example the `deploy/` stack): ignored by
//! default. It proves, with real clients, that the relay accepts the right token, refuses the
//! others, and that its certificate (obtained by Caddy) is valid.
//!
//! ```sh
//! AMANA_E2E_RELAY_URL=https://relay.localhost:18443 \
//! AMANA_E2E_RELAY_QUIC_PORT=17842 \
//! AMANA_E2E_RELAY_CA=/path/to/root.crt \
//! AMANA_E2E_RELAY_TOKEN=test-token-0123456789abcdef \
//!   cargo test -p amana-net --test relay_deployed -- --ignored --nocapture
//! ```

mod common;

use std::time::Duration;

use amana_net::{EndpointAddr, PathKind, RelaySettings, Timeouts};
use amana_storage::ChunkStore;
use common::{blob, FakeNode};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("variable {name} required"))
}

fn settings(token: Option<&str>) -> RelaySettings {
    let mut s = RelaySettings::new(env("AMANA_E2E_RELAY_URL"));
    s.quic_port = std::env::var("AMANA_E2E_RELAY_QUIC_PORT")
        .ok()
        .and_then(|p| p.parse().ok());
    s.auth_token = token.map(str::to_string);
    s.extra_ca_pem = Some(std::fs::read(env("AMANA_E2E_RELAY_CA")).unwrap());
    s.online_wait = Duration::from_secs(10);
    s
}

fn quick() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(12),
        ..Timeouts::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a deployed relay (see the file header)"]
async fn the_deployed_relay_accepts_the_token_and_refuses_everything_else() {
    let good = env("AMANA_E2E_RELAY_TOKEN");

    // 1. Right token on both sides: connection through the relay, transfer.
    let alice = FakeNode::with_quota(64 << 20);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let net_a = alice
        .start_relayed(false, quick(), settings(Some(&good)))
        .await;
    let net_b = bob
        .start_relayed(true, quick(), settings(Some(&good)))
        .await;
    let ticket = net_a.addr();
    let relay = ticket
        .relay_urls()
        .next()
        .expect("the ticket contains the relay")
        .clone();
    println!("ticket relay: {relay}");
    let peer = net_b
        .connect(EndpointAddr::new(ticket.id).with_relay_url(relay))
        .await
        .expect("connection through the deployed relay (certificate, token)");
    assert_eq!(peer.path_kind(), PathKind::Relay);
    let data = blob(2 << 20, 3);
    let id = alice.chunks.put_bytes(&data).unwrap();
    assert_eq!(peer.get_chunk(&id).await.unwrap().unwrap(), data);
    net_a.shutdown().await;
    net_b.shutdown().await;

    // 2. Wrong token, then no token: the relay refuses, the connection does not succeed.
    for token in [Some("wrong-token"), None] {
        let alice = FakeNode::with_quota(64 << 20);
        let bob = FakeNode::new();
        alice.found_family(&[&bob]);
        let net_a = alice.start_relayed(false, quick(), settings(token)).await;
        let net_b = bob.start_relayed(true, quick(), settings(token)).await;
        let ticket = net_a.addr();
        // Without relay access, Alice's ticket does not contain one: we force it, it is Bob who
        // must be refused.
        let relay = amana_net::EndpointAddr::new(ticket.id)
            .with_relay_url(env("AMANA_E2E_RELAY_URL").parse().unwrap());
        let result = net_b.connect(relay).await;
        assert!(
            result.is_err(),
            "token {token:?}: the relay should not have relayed"
        );
        net_a.shutdown().await;
        net_b.shutdown().await;
    }
}
