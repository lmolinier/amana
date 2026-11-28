//! Côté serveur: répond aux requêtes d'un pair authentifié.
//!
//! `handle_request` est une fonction pure au-dessus du [`Backend`]: toute la politique
//! d'accès et toutes les limites sont ici, testables sans réseau.

use crate::{
    wire::{
        ChunkPart, ErrorKind, Request, Response, MAX_CHUNK_BYTES, MAX_HAVE_IDS,
        MAX_HEADS_PER_MESSAGE, MAX_LIST_IDS, MAX_PROOF_LEN, MAX_ROSTER_UPDATES, PART_SIZE,
    },
    Backend, BackendError, PeerAccess,
};

fn denied(what: &str) -> Response {
    Response::error(ErrorKind::NotAuthorized, format!("non autorisé: {what}"))
}

impl From<BackendError> for Response {
    fn from(e: BackendError) -> Self {
        let kind = match &e {
            BackendError::NotAuthorized => ErrorKind::NotAuthorized,
            BackendError::QuotaExceeded { .. } => ErrorKind::QuotaExceeded,
            BackendError::Invalid(_) => ErrorKind::Invalid,
            BackendError::Conflict => ErrorKind::Conflict,
            BackendError::Internal(_) => ErrorKind::Internal,
        };
        Response::error(kind, e.to_string())
    }
}

/// Traite une requête d'un pair dont l'accès a été établi à la poignée de main.
pub fn handle_request(backend: &dyn Backend, access: &PeerAccess, request: Request) -> Response {
    if !backend.revalidate(access) {
        return denied("l'accès de ce pair a été retiré");
    }
    match request {
        Request::Hello(_) => Response::error(ErrorKind::Invalid, "poignée de main déjà effectuée"),

        Request::GetChunk {
            id,
            offset,
            max_len,
        } => {
            if !access.can_read() {
                return denied("lecture");
            }
            let len = (max_len as usize).min(PART_SIZE);
            backend
                .get_chunk_range(&id, offset, len)
                .map(|found| {
                    Response::Chunk(found.map(|(total, bytes)| ChunkPart {
                        total,
                        offset,
                        bytes,
                    }))
                })
                .unwrap_or_else(Into::into)
        }

        Request::HaveChunks { ids } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            if ids.len() > MAX_HAVE_IDS {
                return Response::error(ErrorKind::TooLarge, "trop d'identifiants");
            }
            backend
                .have_chunks(&access.member, &ids)
                .map(Response::Have)
                .unwrap_or_else(Into::into)
        }

        Request::ListHosted { after, limit } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            let limit = (limit as usize).clamp(1, MAX_LIST_IDS);
            backend
                .list_hosted(&access.member, after.as_ref(), limit)
                .map(|(ids, more)| Response::HostedList { ids, more })
                .unwrap_or_else(Into::into)
        }

        Request::DropChunks { ids } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            if ids.len() > MAX_LIST_IDS {
                return Response::error(ErrorKind::TooLarge, "trop d'identifiants");
            }
            backend
                .drop_hosted(&access.member, &ids)
                .map(Response::Dropped)
                .unwrap_or_else(Into::into)
        }

        Request::Challenge {
            id,
            nonce,
            offset,
            len,
        } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            if len == 0 || len > MAX_PROOF_LEN {
                return Response::error(ErrorKind::Invalid, "fenêtre de défi invalide");
            }
            backend
                .prove_chunk(&access.member, &id, &nonce, offset, len)
                .map(Response::Proof)
                .unwrap_or_else(Into::into)
        }

        Request::PutChunk {
            id,
            total,
            offset,
            bytes,
        } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            if total > MAX_CHUNK_BYTES || bytes.len() > PART_SIZE {
                return Response::error(ErrorKind::TooLarge, "chunk ou morceau trop volumineux");
            }
            if offset.saturating_add(bytes.len() as u64) > total {
                return Response::error(ErrorKind::Invalid, "morceau hors des limites du chunk");
            }
            backend
                .put_chunk_part(&access.member, id, total, offset, &bytes)
                .map(Response::Put)
                .unwrap_or_else(Into::into)
        }

        Request::HeadTip { space } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            backend
                .head_tip(&access.member, &space)
                .map(Response::Tip)
                .unwrap_or_else(Into::into)
        }

        Request::GetHeads { space, after_seq } => {
            if !access.can_read() || !backend.may_read_space(access, &space) {
                return denied("lecture de cet espace");
            }
            backend
                .heads_after(&space, after_seq, MAX_HEADS_PER_MESSAGE)
                .map(Response::Heads)
                .unwrap_or_else(Into::into)
        }

        Request::PutHeads { heads } => {
            if !access.can_host() {
                return denied("hébergement");
            }
            if heads.is_empty() || heads.len() > MAX_HEADS_PER_MESSAGE {
                return Response::error(ErrorKind::Invalid, "nombre de versions invalide");
            }
            for head in &heads {
                if head.verify().is_err() {
                    return Response::error(ErrorKind::Invalid, "signature de version invalide");
                }
                // On n'héberge que les espaces de celui qui nous les confie.
                if head.body.author != access.member {
                    return denied("hébergement d'un espace qui n'est pas le vôtre");
                }
            }
            backend
                .put_heads(&access.member, &heads)
                .map(|()| Response::Stored)
                .unwrap_or_else(Into::into)
        }

        Request::GetRoster { community } => {
            if !access.shares_community(&community) {
                return denied("annuaire d'une communauté qui n'est pas commune");
            }
            backend
                .roster(&community)
                .map(Response::Roster)
                .unwrap_or_else(Into::into)
        }

        Request::PushRoster { community, updates } => {
            if !access.shares_community(&community) {
                return denied("annuaire d'une communauté qui n'est pas commune");
            }
            if updates.len() > MAX_ROSTER_UPDATES {
                return Response::error(ErrorKind::TooLarge, "trop de mises à jour");
            }
            backend
                .apply_roster(&community, updates)
                .map(|(applied, rejected)| Response::Applied { applied, rejected })
                .unwrap_or_else(Into::into)
        }

        Request::HostingStatus => {
            if !access.can_host() {
                return denied("hébergement");
            }
            let (used, quota) = backend.hosting_status(&access.member);
            Response::Hosting { used, quota }
        }
    }
}
