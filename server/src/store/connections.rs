//! Saved connections and their passwords.

use super::{Cipher, Result, Store, StoreError};
use crate::secret::Secret;
use rusqlite::{Connection, OptionalExtension, Row, params};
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

/// The new settings and password of a connection.
type Changed = (SavedConnection, Option<Secret>);

/// A saved connection as it was at one moment.
pub struct Stored {
    pub settings: SavedConnection,
    password: Option<Vec<u8>>,
    cipher: Cipher,
}

impl Stored {
    /// Decrypted only here. So with a wrong key the settings can still be read, and a password
    /// entered again.
    pub fn password(&self) -> Result<Option<Secret>> {
        let Some(password) = &self.password else { return Ok(None) };
        Ok(Some(self.cipher.decrypt(&self.settings.id, password)?.into()))
    }
}

const SELECT: &str =
    "SELECT id, name, host, port, database, user, ssl_mode, ca_cert, read_only, color,
            default_schema, password FROM connections";

impl Store {
    pub fn list_connections(&self) -> Result<Vec<SavedConnection>> {
        let db = self.db();
        let mut query = db.prepare_cached(&format!("{SELECT} ORDER BY name COLLATE NOCASE, id"))?;
        let rows = query.query_map([], |row| Ok(self.stored(row)?.settings))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reads the settings and the password together, because another change may follow at once.
    pub fn connection(&self, id: &str) -> Result<Option<Stored>> {
        self.read_connection(&self.db(), id)
    }

    /// Creates or replaces a connection. `None` keeps the saved password; an empty one removes it.
    pub fn save_connection(&self, c: &SavedConnection, password: Option<&str>) -> Result<()> {
        self.write_connection(&self.db(), c, password)
    }

    /// Replaces a connection, if it still exists, with what `change` makes of the saved one and a
    /// password as in [`Store::save_connection`]. Nothing else can be written in between.
    pub fn change_connection<E: From<StoreError>>(
        &self,
        id: &str,
        change: impl FnOnce(&SavedConnection) -> std::result::Result<Changed, E>,
    ) -> std::result::Result<Option<SavedConnection>, E> {
        let mut db = self.db();
        let tx = db.transaction().map_err(StoreError::from)?;
        let Some(saved) = self.read_connection(&tx, id)? else { return Ok(None) };
        let (settings, password) = change(&saved.settings)?;
        let password = password.as_ref().map(|password| password.expose().as_str());
        self.write_connection(&tx, &settings, password)?;
        let changed = self.read_connection(&tx, id)?;
        tx.commit().map_err(StoreError::from)?;
        Ok(changed.map(|changed| changed.settings))
    }

    fn stored(&self, row: &Row) -> rusqlite::Result<Stored> {
        let password: Option<Vec<u8>> = row.get(11)?;
        let settings = SavedConnection {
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
            has_password: password.is_some(),
        };
        Ok(Stored { settings, password, cipher: self.cipher() })
    }

    fn read_connection(&self, db: &Connection, id: &str) -> Result<Option<Stored>> {
        let mut query = db.prepare_cached(&format!("{SELECT} WHERE id = ?1"))?;
        Ok(query.query_row([id], |row| self.stored(row)).optional()?)
    }

    fn write_connection(
        &self,
        db: &Connection,
        c: &SavedConnection,
        password: Option<&str>,
    ) -> Result<()> {
        let encrypted = match password {
            None | Some("") => None,
            Some(password) => Some(self.cipher.encrypt(&c.id, password)?),
        };
        db.execute(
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
}
