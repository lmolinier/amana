//! Défis de présence: un hébergeur prouve qu'il détient les octets, et seulement pour le
//! propriétaire concerné.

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
        assert_eq!(proof, Some(expected), "fenêtre {offset}+{len}");
    }

    // Un nonce neuf donne une autre preuve: une réponse ancienne ne sert à rien.
    let first = peer.challenge(id, [1; 32], 0, 4096).await.unwrap();
    let second = peer.challenge(id, [2; 32], 0, 4096).await.unwrap();
    assert!(first.is_some() && first != second);

    // Un chunk que l'hébergeur n'a pas: pas de preuve.
    let absent = ChunkId::of(b"jamais envoye");
    assert_eq!(peer.challenge(absent, [1; 32], 0, 16).await.unwrap(), None);

    // Fenêtres invalides: refusées.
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
    // Carol ne peut pas apprendre si Alice y a déposé ce chunk, ni en tirer une preuve.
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
    host.chunks.delete(&id).unwrap(); // disque perdu côté hébergeur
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

    // Pagination: triée, complète, sans les chunks des autres.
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

    // Carol ne peut pas supprimer ce qui est hébergé pour Alice.
    assert_eq!(pc.drop_chunks(ids.clone()).await.unwrap(), 0);
    assert_eq!(pa.list_hosted(None, 100).await.unwrap().0.len(), 25);

    // Alice supprime une partie; ce qui n'existe pas est ignoré.
    let mut to_drop = ids[..10].to_vec();
    to_drop.push(ChunkId::of(b"inconnu"));
    assert_eq!(pa.drop_chunks(to_drop).await.unwrap(), 10);
    assert_eq!(
        pa.list_hosted(None, 100).await.unwrap().0,
        ids[10..].to_vec()
    );
    assert_eq!(pa.have_chunks(&ids[..3]).await.unwrap(), vec![false; 3]);

    // Les chunks de Carol sont intacts, et les messages démesurés sont refusés.
    assert_eq!(pc.list_hosted(None, 100).await.unwrap().0.len(), 1);
    let flood = vec![ChunkId::of(b"x"); 5000];
    assert!(pa.drop_chunks(flood).await.is_err());
    for n in [net_h, net_a, net_c] {
        n.shutdown().await;
    }
}
