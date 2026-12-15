//! Application state shared across Tauri commands.
//!
//! Holds the SQLite connection behind a `Mutex` so commands can
//! safely borrow it one at a time (offline desktop app — simple is fine).

use parking_lot::Mutex;
use rusqlite::Connection;

use crate::db::{load_session_staff_id, save_session_staff_id};

/// Global app state managed by Tauri.
pub struct AppState {
    pub db: Mutex<Connection>,
    /// Currently logged-in staff id (None = logged out).
    pub session_staff_id: Mutex<Option<String>>,
}

pub const MEMBER_SESSION_PREFIX: &str = "member:";

impl AppState {
    pub fn new(conn: Connection) -> Self {
        // Restore last session from disk so rebuild / restart stays logged in.
        let restored = load_session_staff_id().and_then(|raw| {
            if let Some(mid) = raw.strip_prefix(MEMBER_SESSION_PREFIX) {
                let exists: Result<String, _> = conn.query_row(
                    "SELECT id FROM members WHERE id = ?1",
                    [mid],
                    |r| r.get(0),
                );
                if exists.is_ok() {
                    return Some(raw);
                }
                crate::db::clear_session_file();
                return None;
            }
            let active: Result<i64, _> = conn.query_row(
                "SELECT is_active FROM staff WHERE id = ?1",
                [&raw],
                |r| r.get(0),
            );
            match active {
                Ok(1) => Some(raw),
                _ => {
                    crate::db::clear_session_file();
                    None
                }
            }
        });

        Self {
            db: Mutex::new(conn),
            session_staff_id: Mutex::new(restored),
        }
    }

    /// Set in-memory session and persist to disk.
    pub fn set_session(&self, staff_id: Option<String>) {
        match &staff_id {
            Some(id) => {
                let _ = save_session_staff_id(id);
            }
            None => crate::db::clear_session_file(),
        }
        *self.session_staff_id.lock() = staff_id;
    }

    /// If the current session is a member account, return their `members.id`.
    pub fn current_member_id(&self) -> Option<String> {
        self.session_staff_id
            .lock()
            .as_deref()
            .and_then(|s| s.strip_prefix(MEMBER_SESSION_PREFIX))
            .map(ToString::to_string)
    }

    /// True when the logged-in user is an association member (not staff).
    pub fn is_member_session(&self) -> bool {
        self.current_member_id().is_some()
    }
}
