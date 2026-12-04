//! Server side: answers the requests of an authenticated peer.
//!
//! `handle_request` is a pure function on top of the [`Backend`]: all the access policy and all
//! the limits live here, testable without a network.

use crate::{
    wire::{
        ChunkPart, ErrorKind, Request, Response, MAX_CHUNK_BYTES, MAX_HAVE_IDS,
        MAX_HEADS_PER_MESSAGE, MAX_LIST_IDS, MAX_PROOF_LEN, MAX_ROSTER_UPDATES, PART_SIZE,
    },
    Backend, BackendError, PeerAccess,
};

fn denied(what: &str) -> Response {
    Response::error(ErrorKind::NotAuthorized, format!("not authorized: {what}"))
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

/// Handles a request from a peer whose access was established at the handshake.
pub fn handle_request(backend: &dyn Backend, access: &PeerAccess, request: Request) -> Response {
    if !backend.revalidate(access) {
        return denied("this peer's access has been withdrawn");
    }
    match request {
        Request::Hello(_) => Response::error(ErrorKind::Invalid, "handshake already done"),

        Request::GetChunk {
            id,
            offset,
            max_len,
        } => {
            if !access.can_read() {
                return denied("read");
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
                return denied("hosting");
            }
            if ids.len() > MAX_HAVE_IDS {
                return Response::error(ErrorKind::TooLarge, "too many identifiers");
            }
            backend
                .have_chunks(&access.member, &ids)
                .map(Response::Have)
                .unwrap_or_else(Into::into)
        }

        Request::ListHosted { after, limit } => {
            if !access.can_host() {
                return denied("hosting");
            }
            let limit = (limit as usize).clamp(1, MAX_LIST_IDS);
            backend
                .list_hosted(&access.member, after.as_ref(), limit)
                .map(|(ids, more)| Response::HostedList { ids, more })
                .unwrap_or_else(Into::into)
        }

        Request::DropSpace { space } => {
            if !access.can_host() {
                return denied("hosting");
            }
            backend
                .drop_space(&access.member, &space)
                .map(|()| Response::Dropped(0))
                .unwrap_or_else(Into::into)
        }

        Request::DropChunks { ids } => {
            if !access.can_host() {
                return denied("hosting");
            }
            if ids.len() > MAX_LIST_IDS {
                return Response::error(ErrorKind::TooLarge, "too many identifiers");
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
                return denied("hosting");
            }
            if len == 0 || len > MAX_PROOF_LEN {
                return Response::error(ErrorKind::Invalid, "invalid challenge window");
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
                return denied("hosting");
            }
            if total > MAX_CHUNK_BYTES || bytes.len() > PART_SIZE {
                return Response::error(ErrorKind::TooLarge, "chunk or piece too large");
            }
            if offset.saturating_add(bytes.len() as u64) > total {
                return Response::error(ErrorKind::Invalid, "piece outside the chunk bounds");
            }
            backend
                .put_chunk_part(&access.member, id, total, offset, &bytes)
                .map(Response::Put)
                .unwrap_or_else(Into::into)
        }

        Request::HeadTip { space } => {
            if !access.can_host() {
                return denied("hosting");
            }
            backend
                .head_tip(&access.member, &space)
                .map(Response::Tip)
                .unwrap_or_else(Into::into)
        }

        Request::GetHeads { space, after_seq } => {
            if !access.can_read() || !backend.may_read_space(access, &space) {
                return denied("reading this space");
            }
            backend
                .heads_after(&space, after_seq, MAX_HEADS_PER_MESSAGE)
                .map(Response::Heads)
                .unwrap_or_else(Into::into)
        }

        Request::PutHeads { heads } => {
            if !access.can_host() {
                return denied("hosting");
            }
            if heads.is_empty() || heads.len() > MAX_HEADS_PER_MESSAGE {
                return Response::error(ErrorKind::Invalid, "invalid number of versions");
            }
            for head in &heads {
                if head.verify().is_err() {
                    return Response::error(ErrorKind::Invalid, "invalid version signature");
                }
                // We only host the spaces of whoever entrusts them to us.
                if head.body.author != access.member {
                    return denied("hosting a space that is not yours");
                }
            }
            backend
                .put_heads(&access.member, &heads)
                .map(|()| Response::Stored)
                .unwrap_or_else(Into::into)
        }

        Request::GetRoster { community } => {
            if !access.shares_community(&community) {
                return denied("roster of a community that is not shared");
            }
            backend
                .roster(&community)
                .map(Response::Roster)
                .unwrap_or_else(Into::into)
        }

        Request::PushRoster { community, updates } => {
            if !access.shares_community(&community) {
                return denied("roster of a community that is not shared");
            }
            if updates.len() > MAX_ROSTER_UPDATES {
                return Response::error(ErrorKind::TooLarge, "too many updates");
            }
            backend
                .apply_roster(&community, updates)
                .map(|(applied, rejected)| Response::Applied { applied, rejected })
                .unwrap_or_else(Into::into)
        }

        Request::HostingStatus => {
            if !access.can_host() {
                return denied("hosting");
            }
            let (used, quota) = backend.hosting_status(&access.member);
            Response::Hosting { used, quota }
        }
    }
}
