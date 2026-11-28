//! Storage port of the directory, and its SQLite adapter.

use std::{path::Path, sync::Mutex};

use amana_identity::MemberId;
use amana_rendezvous_proto::Route;
use amana_shared_kernel::canonical;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the server has reached its maximum number of members")]
    Full,
    #[error("this member already publishes too many devices")]
    TooManyDevices,
    #[error("storage: {0}")]
    Backend(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Backend(e.to_string())
    }
}

/// What the directory retains.
pub trait Store: Send + Sync {
    /// Adds or updates the routes of these devices (and marks the member as known); the member's
    /// other devices are left untouched (a NAS and a computer of the same member each publish
    /// their own). `Full` if the member is new and the server has no room left,
    /// `TooManyDevices` if the member would exceed `max_devices` announced devices.
    fn upsert_routes(
        &self,
        member: &MemberId,
        routes: &[Route],
        now: u64,
        expires_at: u64,
        max_members: usize,
        max_devices: usize,
    ) -> Result<(), StoreError>;

    /// This member's routes that are still valid.
    fn routes_of(&self, member: &MemberId, now: u64) -> Result<Vec<Route>, StoreError>;

    /// Has the member already made itself known?
    fn is_known(&self, member: &MemberId) -> Result<bool, StoreError>;

    /// Deletes expired routes and members silent since before `forget_before`.
    fn purge(&self, now: u64, forget_before: u64) -> Result<usize, StoreError>;

    /// (known members, valid routes)
    fn counts(&self, now: u64) -> Result<(usize, usize), StoreError>;
}

fn key(member: &MemberId) -> Vec<u8> {
    member.verifying_key().as_bytes().to_vec()
}

/// SQLite: a single file, no administration. (`:memory:` for tests.)
pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS members (
                 member BLOB PRIMARY KEY, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS routes (
                 member BLOB NOT NULL, device BLOB NOT NULL, route BLOB NOT NULL,
                 expires_at INTEGER NOT NULL, PRIMARY KEY (member, device));
             CREATE INDEX IF NOT EXISTS routes_expiry ON routes (expires_at);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }
}

impl Store for SqliteStore {
    fn upsert_routes(
        &self,
        member: &MemberId,
        routes: &[Route],
        now: u64,
        expires_at: u64,
        max_members: usize,
        max_devices: usize,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().expect("SQLite lock");
        let tx = conn.transaction()?;
        let id = key(member);
        let known: bool = tx
            .query_row("SELECT 1 FROM members WHERE member = ?1", [&id], |_| Ok(()))
            .optional()?
            .is_some();
        if !known {
            let count: i64 = tx.query_row("SELECT COUNT(*) FROM members", [], |r| r.get(0))?;
            if count as usize >= max_members {
                return Err(StoreError::Full);
            }
            tx.execute(
                "INSERT INTO members (member, first_seen, last_seen) VALUES (?1, ?2, ?2)",
                params![id, now as i64],
            )?;
        } else {
            tx.execute(
                "UPDATE members SET last_seen = ?2 WHERE member = ?1",
                params![id, now as i64],
            )?;
        }
        tx.execute(
            "DELETE FROM routes WHERE member = ?1 AND expires_at <= ?2",
            params![id, now as i64],
        )?;
        let published: Vec<Vec<u8>> = routes
            .iter()
            .map(|r| r.cert.body.device.verifying_key().as_bytes().to_vec())
            .collect();
        let others = {
            let mut stmt = tx.prepare("SELECT device FROM routes WHERE member = ?1")?;
            let rows = stmt.query_map([&id], |r| r.get::<_, Vec<u8>>(0))?;
            let mut n = 0;
            for device in rows {
                if !published.contains(&device?) {
                    n += 1;
                }
            }
            n
        };
        if others + routes.len() > max_devices {
            return Err(StoreError::TooManyDevices);
        }
        for route in routes {
            let bytes = canonical::encode(route).map_err(|e| StoreError::Backend(e.to_string()))?;
            tx.execute(
                "INSERT OR REPLACE INTO routes (member, device, route, expires_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    id,
                    route.cert.body.device.verifying_key().as_bytes().to_vec(),
                    bytes,
                    expires_at as i64
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn routes_of(&self, member: &MemberId, now: u64) -> Result<Vec<Route>, StoreError> {
        let conn = self.conn.lock().expect("SQLite lock");
        let mut stmt = conn.prepare(
            "SELECT route FROM routes WHERE member = ?1 AND expires_at > ?2 ORDER BY device",
        )?;
        let rows = stmt.query_map(params![key(member), now as i64], |r| r.get::<_, Vec<u8>>(0))?;
        let mut out = Vec::new();
        for bytes in rows {
            // An unreadable row is skipped rather than breaking the whole response.
            if let Ok(route) = canonical::decode::<Route>(&bytes?) {
                out.push(route);
            }
        }
        Ok(out)
    }

    fn is_known(&self, member: &MemberId) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("SQLite lock");
        Ok(conn
            .query_row(
                "SELECT 1 FROM members WHERE member = ?1",
                [key(member)],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn purge(&self, now: u64, forget_before: u64) -> Result<usize, StoreError> {
        let mut conn = self.conn.lock().expect("SQLite lock");
        let tx = conn.transaction()?;
        let routes = tx.execute("DELETE FROM routes WHERE expires_at <= ?1", [now as i64])?;
        let members = tx.execute(
            "DELETE FROM members WHERE last_seen < ?1",
            [forget_before as i64],
        )?;
        tx.commit()?;
        Ok(routes + members)
    }

    fn counts(&self, now: u64) -> Result<(usize, usize), StoreError> {
        let conn = self.conn.lock().expect("SQLite lock");
        let members: i64 = conn.query_row("SELECT COUNT(*) FROM members", [], |r| r.get(0))?;
        let routes: i64 = conn.query_row(
            "SELECT COUNT(*) FROM routes WHERE expires_at > ?1",
            [now as i64],
            |r| r.get(0),
        )?;
        Ok((members as usize, routes as usize))
    }
}
