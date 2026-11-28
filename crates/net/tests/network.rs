//! Le réseau pour de vrai: deux points d'accès iroh sur la boucle locale, avec de vraies
//! identités, de vrais certificats et de vraies communautés.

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

/// Une chaîne de versions signées pour un espace.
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
                root: ChunkId::of(format!("racine {seq}").as_bytes()),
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

    let id = alice.chunks.put_bytes(b"octets chiffres").unwrap();
    let absent = ChunkId::of(b"absent");
    assert_eq!(
        peer.get_chunk(&id).await.unwrap().unwrap(),
        b"octets chiffres"
    );
    assert!(peer.get_chunk(&absent).await.unwrap().is_none());

    // « Hébergez-vous ceci pour moi ? » Un chunk simplement présent chez Alice ne compte pas.
    assert_eq!(
        peer.have_chunks(&[id, absent]).await.unwrap(),
        vec![false, false]
    );
    let stored = ChunkId::of(b"confie");
    assert!(peer.put_chunk(stored, b"confie").await.unwrap());
    assert_eq!(
        peer.have_chunks(&[id, stored]).await.unwrap(),
        vec![false, true]
    );

    // Dans l'autre sens aussi.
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

    // Carole n'est dans aucune communauté d'Alice: Alice la refuse.
    let err = net_c.connect(net_a.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    // Et Alice, en se connectant à Carole, est refusée de la même façon.
    let err = net_a.connect(net_c.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_accepts_anyone_is_still_checked_by_the_client() {
    let (alice, mallory) = (FakeNode::new(), FakeNode::new());
    alice.found_family(&[]);
    mallory.lenient.store(true, Ordering::SeqCst); // le serveur de Mallory laisse entrer tout le monde
    let (net_a, net_m) = (alice.start().await, mallory.start().await);

    // Alice vérifie à son tour Mallory: elle n'envoie rien à un inconnu.
    let err = net_a.connect(net_m.addr()).await.err().unwrap();
    assert!(refused(&err), "{err}");
    net_a.shutdown().await;
    net_m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_borrow_another_devices_certificate() {
    let (alice, bob, mallory) = (FakeNode::new(), FakeNode::new(), FakeNode::new());
    alice.found_family(&[&bob]);
    // Mallory rejoue le message d'ouverture de Bob, qu'elle a intercepté. Le transport dit
    // qu'elle est Mallory: le certificat de Bob ne correspond pas à l'appareil connecté.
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
    let id = alice.chunks.put_bytes(b"chunk partage").unwrap();
    let (net_a, net_d) = (alice.start().await, dave.start().await);

    let peer = net_d.connect(net_a.addr()).await.unwrap();
    assert!(!peer.access().is_community_member());
    assert!(peer.access().owns_spaces_i_read);
    assert_eq!(
        peer.get_chunk(&id).await.unwrap().unwrap(),
        b"chunk partage"
    );
    assert_eq!(peer.get_heads(space, None).await.unwrap().len(), 2);
    assert_eq!(peer.get_heads(space, Some(0)).await.unwrap().len(), 1);

    // Ni hébergement, ni annuaire, ni espace qui n'est pas partagé avec lui.
    let err = peer.put_chunk(ChunkId::of(b"x"), b"x").await.unwrap_err();
    assert!(refused(&err), "{err}");
    let community = alice.communities.lock().unwrap()[0].id();
    assert!(refused(&peer.get_roster(community).await.unwrap_err()));
    assert!(refused(&peer.hosting_status().await.unwrap_err()));
    let other = Space::create(&alice.member).id();
    assert!(refused(&peer.get_heads(other, None).await.unwrap_err()));
    // Les questions d'hébergement sont réservées aux hôtes.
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
    // Idempotent: un chunk déjà hébergé ne compte pas deux fois.
    assert!(!peer.put_chunk(id1, &first).await.unwrap());
    assert_eq!(peer.hosting_status().await.unwrap(), (60_000, 100_000));

    // Le quota est tenu.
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
    // Des octets qui ne correspondent pas à l'identifiant sont refusés.
    let err = peer
        .put_chunk(ChunkId::of(b"autre chose"), b"menteur")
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
    assert!(!alice.chunks.has(&ChunkId::of(b"autre chose")).unwrap());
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
    peer.put_heads(heads[..2].to_vec()).await.unwrap(); // déjà connues: sans effet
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

    // Une fourche (même numéro, autre contenu) est refusée.
    let fork = Head::sign(
        &bob.member,
        HeadBody {
            root: ChunkId::of(b"fourche"),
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

    // Bob ne peut pas faire héberger un espace signé par quelqu'un d'autre.
    let foreign = chain(&alice, Space::create(&alice.member).id(), 1);
    assert!(refused(&peer.put_heads(foreign).await.unwrap_err()));
    // Ni une version dont la signature a été altérée.
    let mut forged = chain(&bob, Space::create(&bob.member).id(), 1);
    forged[0].body.root = ChunkId::of(b"modifiee");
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

    // Alice retire Carole; Bob l'apprend en demandant l'annuaire d'Alice.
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

    // Un annuaire d'une autre communauté est refusé d'emblée.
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
    let id = alice.chunks.put_bytes(b"donnee").unwrap();
    assert!(peer.get_chunk(&id).await.unwrap().is_some());

    // Alice révoque Bob pendant que la connexion est ouverte.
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
    // L'horloge du faux nœud avance: laisse passer la seconde de la révocation.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    let err = peer.get_chunk(&id).await.unwrap_err();
    assert!(refused(&err), "{err}");
    // Et une reconnexion est refusée aussi.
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

    // 64 chunks demandés en parallèle sur la même connexion.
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

    // Un chunk de 8 Mio, dans les deux sens.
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
