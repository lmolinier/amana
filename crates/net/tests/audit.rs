//! Presence challenges: a host proves it holds the bytes, and only for the owner concerned.

mod common;

use amana_net::{challenge_proof, challenge_window, ErrorKind, NetError};
use amana_storage::{ChunkId, ChunkStore};
use common::{blob, FakeNode};

#[tokio::test(flavor = "multi_thread")]
async fn a_host_proves_it_holds_the_bytes() {
    let (host, owner) = (FakeNode::with_quota(64 << 20), FakeNode::new());
    host.found_family(&[&owner]);
    let (net_h, net_o) = (host.start().await, owner.start().await);
    let peer = net_o.connect(net_h.addr()).await.unwrap();

    let data = blob(1_000_000, 1);
    let id = ChunkId::of(&data);
    peer.put_chunk(id, &data).await.unwrap();

    for (offset, len) in [
        (0u64, 1000u32),
        (999_000, 1000),
        (123_456, 65_536),
        (0, 262_144),
    ] {
        let nonce = [7u8; 32];
        let proof = peer.challenge(id, nonce, offset, len).await.unwrap();
        let expected = challenge_proof(
            &nonce,
            &id,
            offset,
            &data[offset as usize..][..len as usize],
        );
        assert_eq!(proof, Some(expected), "window {offset}+{len}");
    }

    // A fresh nonce gives a different proof: an old answer is useless.
    let first = peer.challenge(id, [1; 32], 0, 4096).await.unwrap();
    let second = peer.challenge(id, [2; 32], 0, 4096).await.unwrap();
    assert!(first.is_some() && first != second);

    // A chunk the host does not have: no proof.
    let absent = ChunkId::of(b"never sent");
    assert_eq!(peer.challenge(absent, [1; 32], 0, 16).await.unwrap(), None);

    // Invalid windows: rejected.
    for (offset, len) in [(0u64, 0u32), (999_999, 2), (u64::MAX, 16), (0, 262_145)] {
        let err = peer.challenge(id, [1; 32], offset, len).await.unwrap_err();
        assert!(
            matches!(
                err,
                NetError::Remote {
                    kind: ErrorKind::Invalid,
                    ..
                }
            ),
            "{offset}+{len}: {err:?}"
        );
    }
    net_h.shutdown().await;
    net_o.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_cannot_be_challenged_about_another_members_data() {
    let host = FakeNode::with_quota(64 << 20);
    let (alice, carol) = (FakeNode::new(), FakeNode::new());
    host.found_family(&[&alice, &carol]);
    let net_h = host.start().await;
    let (net_a, net_c) = (alice.start().await, carol.start().await);
    let (pa, pc) = (
        net_a.connect(net_h.addr()).await.unwrap(),
        net_c.connect(net_h.addr()).await.unwrap(),
    );
    let data = blob(50_000, 2);
    let id = ChunkId::of(&data);
    pa.put_chunk(id, &data).await.unwrap();
    assert!(pa.challenge(id, [1; 32], 0, 100).await.unwrap().is_some());
    // Carol cannot learn whether Alice stored this chunk there, nor derive a proof from it.
    assert_eq!(pc.challenge(id, [1; 32], 0, 100).await.unwrap(), None);
    for n in [net_h, net_a, net_c] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_lost_the_bytes_cannot_answer() {
    let (host, owner) = (FakeNode::with_quota(64 << 20), FakeNode::new());
    host.found_family(&[&owner]);
    let (net_h, net_o) = (host.start().await, owner.start().await);
    let peer = net_o.connect(net_h.addr()).await.unwrap();
    let data = blob(300_000, 3);
    let id = ChunkId::of(&data);
    peer.put_chunk(id, &data).await.unwrap();
    assert!(peer
        .challenge(id, [9; 32], 0, 1000)
        .await
        .unwrap()
        .is_some());
    host.chunks.delete(&id).unwrap(); // disk lost on the host side
    assert_eq!(peer.challenge(id, [9; 32], 0, 1000).await.unwrap(), None);
    let _ = challenge_window(0, 0.0);
    net_h.shutdown().await;
    net_o.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosted_chunks_can_be_listed_and_dropped_by_their_owner_only() {
    let host = FakeNode::with_quota(64 << 20);
    let (alice, carol) = (FakeNode::new(), FakeNode::new());
    host.found_family(&[&alice, &carol]);
    let net_h = host.start().await;
    let (net_a, net_c) = (alice.start().await, carol.start().await);
    let (pa, pc) = (
        net_a.connect(net_h.addr()).await.unwrap(),
        net_c.connect(net_h.addr()).await.unwrap(),
    );
    let mut ids = Vec::new();
    for i in 0..25u64 {
        let data = blob(2_000, 100 + 2 * i);
        let id = ChunkId::of(&data);
        pa.put_chunk(id, &data).await.unwrap();
        ids.push(id);
    }
    let carol_data = blob(2_000, 999);
    pc.put_chunk(ChunkId::of(&carol_data), &carol_data)
        .await
        .unwrap();
    ids.sort();

    // Pagination: sorted, complete, without other members' chunks.
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let (page, more) = pa.list_hosted(after, 10).await.unwrap();
        assert!(page.len() <= 10);
        after = page.last().copied();
        seen.extend(page);
        if !more {
            break;
        }
    }
    assert_eq!(seen, ids);

    // Carol cannot delete what is hosted for Alice.
    assert_eq!(pc.drop_chunks(ids.clone()).await.unwrap(), 0);
    assert_eq!(pa.list_hosted(None, 100).await.unwrap().0.len(), 25);

    // Alice deletes some; what does not exist is ignored.
    let mut to_drop = ids[..10].to_vec();
    to_drop.push(ChunkId::of(b"unknown"));
    assert_eq!(pa.drop_chunks(to_drop).await.unwrap(), 10);
    assert_eq!(
        pa.list_hosted(None, 100).await.unwrap().0,
        ids[10..].to_vec()
    );
    assert_eq!(pa.have_chunks(&ids[..3]).await.unwrap(), vec![false; 3]);

    // Carol's chunks are intact, and oversized messages are rejected.
    assert_eq!(pc.list_hosted(None, 100).await.unwrap().0.len(), 1);
    let flood = vec![ChunkId::of(b"x"); 5000];
    assert!(pa.drop_chunks(flood).await.is_err());
    for n in [net_h, net_a, net_c] {
        n.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_forgets_a_deleted_space_for_its_owner_only() {
    let host = FakeNode::with_quota(64 << 20);
    let (alice, carol) = (FakeNode::new(), FakeNode::new());
    host.found_family(&[&alice, &carol]);
    let space = amana_library::SpaceId::from_hash(amana_crypto::Hash::of(b"space"));
    for owner in [&alice, &carol] {
        host.hosted_spaces
            .lock()
            .unwrap()
            .entry(owner.member.id())
            .or_default()
            .insert(space);
    }
    let net_h = host.start().await;
    let (net_a, net_c) = (alice.start().await, carol.start().await);
    let pa = net_a.connect(net_h.addr()).await.unwrap();
    pa.drop_space(space).await.unwrap();
    {
        let hosted = host.hosted_spaces.lock().unwrap();
        assert!(!hosted[&alice.member.id()].contains(&space));
        assert!(
            hosted[&carol.member.id()].contains(&space),
            "carol's copy is not alice's to drop"
        );
    }
    for n in [net_h, net_a, net_c] {
        n.shutdown().await;
    }
}
