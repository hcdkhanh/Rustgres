//! Saved connections and their passwords.

use super::{Result, Store};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
    VerifyFull,
}

impl SslMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SslMode::Disable => "disable",
            SslMode::Prefer => "prefer",
            SslMode::Require => "require",
            SslMode::VerifyFull => "verify-full",
        }
    }

    pub fn parse(text: &str) -> Option<SslMode> {
        [SslMode::Disable, SslMode::Prefer, SslMode::Require, SslMode::VerifyFull]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub ssl_mode: SslMode,
    pub ca_cert: Option<String>,
    pub read_only: bool,
    pub color: Option<String>,
    /// Searched first for names without a schema.
    pub default_schema: Option<String>,
    /// Reported by the store and ignored when saving.
    pub has_password: bool,
}

impl Store {
    pub fn list_connections(&self) -> Result<Vec<SavedConnection>> {
        let db = self.db();
        let mut query = db.prepare_cached(
            "SELECT id, name, host, port, database, user, ssl_mode, ca_cert, read_only, color,
                    default_schema, password IS NOT NULL
             FROM connections ORDER BY name COLLATE NOCASE, id",
        )?;
        let rows = query.query_map([], |row| {
            Ok(SavedConnection {
                id: row.get(0)?,
                name: row.get(1)?,
                host: row.get(2)?,
                port: row.get(3)?,
                database: row.get(4)?,
                user: row.get(5)?,
                // Fall back to the strictest mode rather than a weaker one.
                ssl_mode: SslMode::parse(&row.get::<_, String>(6)?).unwrap_or(SslMode::VerifyFull),
                ca_cert: row.get(7)?,
                read_only: row.get(8)?,
                color: row.get(9)?,
                default_schema: row.get(10)?,
                has_password: row.get(11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Creates or replaces a connection. `None` keeps the saved password; an empty one removes it.
    pub fn save_connection(&self, c: &SavedConnection, password: Option<&str>) -> Result<()> {
        let encrypted = match password {
            None | Some("") => None,
            Some(password) => Some(self.cipher.encrypt(&c.id, password)?),
        };
        self.db().execute(
            "INSERT INTO connections (id, name, host, port, database, user, ssl_mode, ca_cert,
                                      read_only, color, default_schema, password)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (id) DO UPDATE SET
                name = ?2, host = ?3, port = ?4, database = ?5, user = ?6, ssl_mode = ?7,
                ca_cert = ?8, read_only = ?9, color = ?10, default_schema = ?11,
                password = CASE WHEN ?13 THEN password ELSE ?12 END",
            params![
                c.id,
                c.name,
                c.host,
                c.port,
                c.database,
                c.user,
                c.ssl_mode.as_str(),
                c.ca_cert,
                c.read_only,
                c.color,
                c.default_schema,
                encrypted,
                password.is_none()
            ],
        )?;
        Ok(())
    }

    pub fn delete_connection(&self, id: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM tabs WHERE connection_id = ?1", [id])?;
        tx.execute("DELETE FROM history WHERE connection_id = ?1", [id])?;
        // Saved queries are the user's work and may fit another connection.
        tx.execute("UPDATE saved_queries SET connection_id = NULL WHERE connection_id = ?1", [id])?;
        let diagrams = format!("diagram.{id}.");
        tx.execute("DELETE FROM settings WHERE substr(name, 1, length(?1)) = ?1", [diagrams])?;
        tx.execute("DELETE FROM connections WHERE id = ?1", [id])?;
        Ok(tx.commit()?)
    }

    pub fn connection_password(&self, id: &str) -> Result<Option<String>> {
        let stored: Option<Option<Vec<u8>>> = self
            .db()
            .query_row("SELECT password FROM connections WHERE id = ?1", [id], |row| row.get(0))
            .optional()?;
        stored.flatten().map(|bytes| self.cipher.decrypt(id, &bytes)).transpose()
    }
}
