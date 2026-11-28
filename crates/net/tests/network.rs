//! The real network: two iroh endpoints on the loopback, with real identities, real
//! certificates and real communities.

mod common;

use std::sync::atomic::Ordering;

use amana_community::CommunityUpdate;
use amana_crypto::Hash;
use amana_library::{Epoch, Head, HeadBody, Space, SpaceId};
use amana_net::{ErrorKind, NetError};
use amana_shared_kernel::Timestamp;
use amana_storage::{ChunkId, ChunkStore};
use common::FakeNode;

fn refused(err: &NetError) -> bool {
    err.is_not_authorized()
}

/// A chain of signed versions for a space.
fn chain(owner: &FakeNode, space: SpaceId, len: u64) -> Vec<Head> {
    let mut heads: Vec<Head> = Vec::new();
    for seq in 0..len {
        let head = Head::sign(
            &owner.member,
            HeadBody {
                space,
                epoch: Epoch::FIRST,
                seq,
                prev: heads.last().map(Head::hash),
                root: ChunkId::of(format!("root {seq}").as_bytes()),
                author: owner.member.id(),
                timestamp: Timestamp::from_secs(seq),
            },
        )
        .unwrap();
        heads.push(head);
    }
    heads
}

#[tokio::test(flavor = "multi_thread")]
async fn community_members_connect_and_exchange_chunks() {
    let (alice, bob) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);

    let peer = net_b.connect(net_a.addr()).await.unwrap();
    assert_eq!(peer.access().member, alice.id());
    assert!(peer.access().is_community_member());
    assert_eq!(peer.device(), net_a.id());

    let id = alice.chunks.put_bytes(b"encrypted bytes").unwrap();
    let absent = ChunkId::of(b"absent");
    assert_eq!(
        peer.get_chunk(&id).await.unwrap().unwrap(),
        b"encrypted bytes"
    );
    assert!(peer.get_chunk(&absent).await.unwrap().is_none());

    // "Do you host this for me?" A chunk merely present at Alice's does not count.
    assert_eq!(
        peer.have_chunks(&[id, absent]).await.unwrap(),
        vec![false, false]
    );
    let stored = ChunkId::of(b"entrusted");
    assert!(peer.put_chunk(stored, b"entrusted").await.unwrap());
    assert_eq!(
        peer.have_chunks(&[id, stored]).await.unwrap(),
        vec![false, true]
    );

    // The other way around too.
    let back = net_a.connect(net_b.addr()).await.unwrap();
    assert_eq!(back.access().member, bob.id());
    net_a.shutdown().await;
    net_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_are_refused_on_both_sides() {
    let (alice, bob, carol) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    let (net_a, net_c) = (alice.start().await, carol.start().await);

    // Carol is in none of Alice's communities: Alice refuses her.
    let err = net_c.connect(net_a.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    // And Alice, connecting to Carol, is refused in the same way.
    let err = net_a.connect(net_c.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_accepts_anyone_is_still_checked_by_the_client() {
    let (alice, mallory) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[]);
    mallory.lenient.store(true, Ordering::SeqCst); // Mallory's server lets everyone in
    let (net_a, net_m) = (alice.start().await, mallory.start().await);

    // Alice in turn checks Mallory: she sends nothing to a stranger.
    let err = net_a.connect(net_m.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_borrow_another_devices_certificate() {
    let (alice, bob, mallory) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    // Mallory replays Bob's opening message, which she intercepted. The transport says she is
    // Mallory: Bob's certificate does not match the connected device.
    *mallory.hello_override.lock().unwrap() = Some(amana_net::Backend::hello(bob.as_ref()));
    let (net_a, net_m) = (alice.start().await, mallory.start().await);

    let err = net_m.connect(net_a.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_reader_outside_the_community_can_read_but_not_host() {
    let (alice, dave) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[]);
    let space = Space::create(&alice.member).id();
    alice.my_spaces.lock().unwrap().insert(space);
    alice.my_readers.lock().unwrap().insert(dave.id());
    dave.reads_from.lock().unwrap().insert(alice.id());
    let heads = chain(&alice, space, 2);
    for h in &heads {
        amana_library::HeadStore::append(&alice.heads, h).unwrap();
    }
    let id = alice.chunks.put_bytes(b"shared chunk").unwrap();
    let (net_a, net_d) = (alice.start().await, dave.start().await);

    let peer = net_d.connect(net_a.addr()).await.unwrap();
    assert!(!peer.access().is_community_member());
    assert!(peer.access().owns_spaces_i_read);
    assert_eq!(peer.get_chunk(&id).await.unwrap().unwrap(), b"shared chunk");
    assert_eq!(peer.get_heads(space, None).await.unwrap().len(), 2);
    assert_eq!(peer.get_heads(space, Some(0)).await.unwrap().len(), 1);

    // No hosting, no roster, no space that is not shared with him.
    let err = peer.put_chunk(ChunkId::of(b"x"), b"x").await.unwrap_err();
    assert!(refused(&err), "{err}");
    let community = alice.communities.lock().unwrap()[0].id();
    assert!(refused(&peer.get_roster(community).await.unwrap_err()));
    assert!(refused(&peer.hosting_status().await.unwrap_err()));
    let other = Space::create(&alice.member).id();
    assert!(refused(&peer.get_heads(other, None).await.unwrap_err()));
    // Hosting queries are reserved for hosts.
    assert!(refused(&peer.head_tip(space).await.unwrap_err()));
    assert!(refused(&peer.have_chunks(&[id]).await.unwrap_err()));
    net_a.shutdown().await;
    net_d_shutdown(net_d).await;
}

async fn net_d_shutdown(n: amana_net::Network) {
    n.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosting_is_verified_and_limited_by_quota() {
    let alice = FakeNode::with_quota(100_000);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let peer = net_b.connect(net_a.addr()).await.unwrap();

    let first = vec![1u8; 60_000];
    let id1 = ChunkId::of(&first);
    assert!(peer.put_chunk(id1, &first).await.unwrap());
    // Idempotent: an already hosted chunk does not count twice.
    assert!(!peer.put_chunk(id1, &first).await.unwrap());
    assert_eq!(peer.hosting_status().await.unwrap(), (60_000, 100_000));

    // The quota is enforced.
    let second = vec![2u8; 60_000];
    let err = peer
        .put_chunk(ChunkId::of(&second), &second)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::QuotaExceeded,
                ..
            }
        ),
        "{err}"
    );
    // Bytes that do not match the identifier are rejected.
    let err = peer
        .put_chunk(ChunkId::of(b"something else"), b"liar")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Invalid,
                ..
            }
        ),
        "{err}"
    );
    assert!(!alice.chunks.has(&ChunkId::of(b"something else")).unwrap());
    net_a.shutdown().await;
    net_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn heads_are_hosted_only_for_their_author_and_stay_a_chain() {
    let (alice, bob) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let peer = net_b.connect(net_a.addr()).await.unwrap();

    let space = Space::create(&bob.member).id();
    let heads = chain(&bob, space, 5);
    peer.put_heads(heads[..3].to_vec()).await.unwrap();
    peer.put_heads(heads[3..].to_vec()).await.unwrap();
    peer.put_heads(heads[..2].to_vec()).await.unwrap(); // already known: no effect
    assert_eq!(
        peer.head_tip(space).await.unwrap(),
        Some((4, heads[4].hash()))
    );
    let tail = peer.get_heads(space, Some(2)).await.unwrap();
    assert_eq!(
        tail.iter().map(|h| h.body.seq).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(peer.get_heads(space, None).await.unwrap().len(), 5);

    // A fork (same number, different content) is rejected.
    let fork = Head::sign(
        &bob.member,
        HeadBody {
            root: ChunkId::of(b"fork"),
            ..heads[4].body.clone()
        },
    )
    .unwrap();
    let err = peer.put_heads(vec![fork]).await.unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Conflict,
                ..
            }
        ),
        "{err}"
    );

    // Bob cannot have a space signed by someone else hosted.
    let foreign = chain(&alice, Space::create(&alice.member).id(), 1);
    assert!(refused(&peer.put_heads(foreign).await.unwrap_err()));
    // Nor a version whose signature has been tampered with.
    let mut forged = chain(&bob, Space::create(&bob.member).id(), 1);
    forged[0].body.root = ChunkId::of(b"modified");
    let err = peer.put_heads(forged).await.unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Remote {
                kind: ErrorKind::Invalid,
                ..
            }
        ),
        "{err}"
    );
    net_a.shutdown().await;
    net_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rosters_synchronize_and_revocations_propagate() {
    let (alice, bob, carol) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob, &carol]);
    let community = alice.communities.lock().unwrap()[0].id();
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let peer = net_b.connect(net_a.addr()).await.unwrap();

    // Alice removes Carol; Bob learns it by requesting Alice's roster.
    {
        let mut communities = alice.communities.lock().unwrap();
        let now = Timestamp::from_secs(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 1,
        );
        communities[0]
            .remove_member(&alice.member, carol.id(), now)
            .unwrap();
    }
    let updates = peer.get_roster(community).await.unwrap();
    assert!(updates
        .iter()
        .any(|u| matches!(u, CommunityUpdate::Revocation(_))));
    let (applied, rejected) = bob.apply_roster_for_test(&community, updates);
    assert_eq!((applied > 0, rejected), (true, 0));

    // A roster of another community is rejected outright.
    let foreign = FakeNode::new();
    foreign.found_family(&[]);
    let foreign_id = foreign.communities.lock().unwrap()[0].id();
    assert!(refused(&peer.get_roster(foreign_id).await.unwrap_err()));
    assert!(refused(
        &peer.push_roster(foreign_id, vec![]).await.unwrap_err()
    ));
    net_a.shutdown().await;
    net_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_member_is_cut_off_on_the_open_connection() {
    let (alice, bob) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let peer = net_b.connect(net_a.addr()).await.unwrap();
    let id = alice.chunks.put_bytes(b"data").unwrap();
    assert!(peer.get_chunk(&id).await.unwrap().is_some());

    // Alice revokes Bob while the connection is open.
    let later = Timestamp::from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1,
    );
    alice.communities.lock().unwrap()[0]
        .remove_member(&alice.member, bob.id(), later)
        .unwrap();
    // The fake node's clock advances: let the revocation's second pass.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    let err = peer.get_chunk(&id).await.unwrap_err();
    assert!(refused(&err), "{err}");
    // And a reconnection is refused too.
    let err = net_b.connect(net_a.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_parallel_requests_and_large_chunks_share_one_connection() {
    let alice = FakeNode::with_quota(64 * 1024 * 1024);
    let bob = FakeNode::new();
    alice.found_family(&[&bob]);
    let (net_a, net_b) = (alice.start().await, bob.start().await);
    let peer = net_b.connect(net_a.addr()).await.unwrap();

    // 64 chunks requested in parallel over the same connection.
    let ids: Vec<ChunkId> = (0..64u32)
        .map(|i| {
            alice
                .chunks
                .put_bytes(&i.to_be_bytes().repeat(2000))
                .unwrap()
        })
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for (i, id) in ids.iter().enumerate() {
        let (peer, id) = (peer.clone(), *id);
        tasks.spawn(async move { (i, peer.get_chunk(&id).await.unwrap().unwrap()) });
    }
    let mut seen = 0;
    while let Some(result) = tasks.join_next().await {
        let (i, bytes) = result.unwrap();
        assert_eq!(bytes, (i as u32).to_be_bytes().repeat(2000));
        seen += 1;
    }
    assert_eq!(seen, 64);

    // An 8 MiB chunk, in both directions.
    let big: Vec<u8> = (0..8 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let big_id = ChunkId::of(&big);
    assert!(peer.put_chunk(big_id, &big).await.unwrap());
    assert_eq!(peer.get_chunk(&big_id).await.unwrap().unwrap(), big);
    assert_eq!(
        Hash::of(&alice.chunks.get(&big_id).unwrap()),
        *big_id.hash()
    );
    net_a.shutdown().await;
    net_b.shutdown().await;
}
