mod secrets;

use super::tabs::to_the_end;
use crate::{
    AppState,
    error::ApiError,
    pg::connect::ConnConfig,
    secret::Secret,
    store::{SavedConnection, Secrets, SslMode},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use tokio::task::JoinSet;

/// The connection given in `DATABASE_URL`.
const ENV_ID: &str = "env";

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    /// Set when testing changes to a saved connection.
    #[serde(default, skip_serializing)]
    id: Option<String>,
    name: String,
    host: String,
    port: u16,
    database: String,
    user: String,
    /// `None` means the saved password.
    #[serde(serialize_with = "reveal")]
    password: Option<Secret>,
    ssl_mode: SslMode,
    ca_cert: Option<String>,
    read_only: bool,
    color: Option<String>,
    #[serde(default)]
    default_schema: Option<String>,
}

/// Sends a password back to the user, who has just pasted it as part of an address.
fn reveal<S: Serializer>(password: &Option<Secret>, to: S) -> std::result::Result<S::Ok, S::Error> {
    password.as_ref().map(Secret::expose).serialize(to)
}

impl Form {
    fn check(mut self) -> Result<Form> {
        for field in [&mut self.name, &mut self.host, &mut self.database, &mut self.user] {
            *field = field.trim().to_owned();
        }
        for (label, value) in
            [("host", &self.host), ("database", &self.database), ("user", &self.user)]
        {
            if value.is_empty() {
                return Err(ApiError::invalid(format!("Enter the {label}.")));
            }
        }
        if self.port == 0 {
            return Err(ApiError::invalid("Enter a port from 1 to 65535."));
        }
        if self.name.is_empty() {
            self.name = format!("{} on {}", self.database, self.host);
        }
        self.ca_cert = self.ca_cert.filter(|pem| !pem.trim().is_empty());
        self.default_schema = self.default_schema.filter(|name| !name.trim().is_empty());
        Ok(self)
    }

    fn into_saved(self, id: String) -> (SavedConnection, Secrets) {
        let settings = SavedConnection {
            id,
            name: self.name,
            host: self.host,
            port: self.port,
            database: self.database,
            user: self.user,
            ssl_mode: self.ssl_mode,
            ca_cert: self.ca_cert,
            read_only: self.read_only,
            color: self.color,
            default_schema: self.default_schema,
            has_password: false,
            ssh: None,
        };
        (settings, Secrets { password: self.password, ..Secrets::default() })
    }
}

/// Finds what is needed to open a saved connection.
pub async fn resolve(app: &AppState, id: &str) -> Result<ConnConfig> {
    if id == ENV_ID
        && let Some(config) = env_connection(app)
    {
        return Ok(config);
    }
    let id = id.to_owned();
    app.with_store(move |store| {
        let saved = store.connection(&id)?.ok_or_else(unknown)?;
        let password = saved.password()?;
        Ok(config(saved.settings, password))
    })
    .await
}

fn unknown() -> ApiError {
    ApiError::not_found("The connection")
}

/// How to reach the database of a connection.
fn config(c: SavedConnection, password: Option<Secret>) -> ConnConfig {
    ConnConfig {
        host: c.host,
        port: c.port,
        database: c.database,
        user: c.user,
        password,
        ssl_mode: c.ssl_mode,
        ca_cert: c.ca_cert,
        read_only: c.read_only,
        default_schema: c.default_schema,
        ssh: None,
    }
}

/// `main` has already checked that the address is valid.
fn env_connection(app: &AppState) -> Option<ConnConfig> {
    ConnConfig::from_url(app.config.database_url.as_ref()?.expose()).ok()
}

fn env_settings(c: &ConnConfig) -> SavedConnection {
    SavedConnection {
        id: ENV_ID.into(),
        name: "default".into(),
        host: c.host.clone(),
        port: c.port,
        database: c.database.clone(),
        user: c.user.clone(),
        ssl_mode: c.ssl_mode,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
        has_password: c.password.is_some(),
        ssh: None,
    }
}

fn refuse_env(id: &str) -> Result<()> {
    if id != ENV_ID {
        return Ok(());
    }
    let message = "This connection comes from DATABASE_URL and cannot be changed here.";
    Err(ApiError::new(StatusCode::FORBIDDEN, "fixed_connection", message))
}

pub async fn list(State(app): State<AppState>) -> Result<Json<Vec<SavedConnection>>> {
    let mut connections = app.with_store(|store| Ok(store.list_connections()?)).await?;
    if let Some(c) = env_connection(&app) {
        connections.insert(0, env_settings(&c));
    }
    Ok(Json(connections))
}

pub async fn create(
    State(app): State<AppState>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(e.to_string()))?;
    let id = format!("c{:016x}", u64::from_be_bytes(bytes));
    let form = form.check()?;
    app.with_store(move |store| {
        let (settings, secrets) = form.into_saved(id);
        store.save_connection(&settings, &secrets)?;
        Ok(Json(store.connection(&settings.id)?.ok_or_else(unknown)?.settings))
    })
    .await
}

pub async fn update(
    State(app): State<AppState>,
    Path(id): Path<String>,
    Json(form): Json<Form>,
) -> Result<Json<SavedConnection>> {
    refuse_env(&id)?;
    let form = form.check()?;
    app.with_store(move |store| {
        let change = |saved: &SavedConnection| -> Result<_> {
            let (settings, secrets) = form.into_saved(saved.id.clone());
            secrets::check(saved, &settings, &secrets)?;
            Ok((settings, secrets))
        };
        Ok(Json(store.change_connection(&id, change)?.ok_or_else(unknown)?))
    })
    .await
}

pub async fn delete(State(app): State<AppState>, Path(id): Path<String>) -> Result<StatusCode> {
    refuse_env(&id)?;
    to_the_end(async move {
        app.catalogs.close(&id);
        let connection = id.clone();
        let tabs = app
            .with_store(move |store| {
                let tabs = store.list_tabs()?.into_iter().filter(|tab| tab.connection_id == id);
                let tabs: Vec<String> = tabs.map(|tab| tab.id).collect();
                store.delete_connection(&id)?;
                Ok(tabs)
            })
            .await?;
        // Together, because each may wait for a server that does not answer.
        let mut closing = JoinSet::new();
        for tab in tabs {
            let sessions = app.sessions.clone();
            closing.spawn(async move { sessions.close(&tab).await });
        }
        closing.spawn(async move { app.imports.close(&connection).await });
        closing.join_all().await;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub async fn test(State(app): State<AppState>, Json(form): Json<Form>) -> Result<Json<Value>> {
    let form = form.check()?;
    let id = form.id.clone();
    let (settings, mut secrets) = form.into_saved(id.clone().unwrap_or_default());
    if let Some(id) = id {
        secrets = with_saved(&app, id, &settings, secrets).await?;
    }
    let password = secrets.password.filter(|password| !password.expose().is_empty());
    let config = config(settings, password);
    let connected = config.connect().await?;
    let row = connected.client.query_one("SHOW server_version", &[]).await;
    let version: String =
        row.map_err(|e| ApiError::from(crate::pg::event::PgFail::from(e)))?.get(0);
    Ok(Json(json!({ "version": version })))
}

/// The secrets to test a changed connection with: the given ones, and for the others the saved ones
/// as far as they may be used.
async fn with_saved(
    app: &AppState,
    id: String,
    new: &SavedConnection,
    given: Secrets,
) -> Result<Secrets> {
    if id == ENV_ID
        && let Some(config) = env_connection(app)
    {
        secrets::check(&env_settings(&config), new, &given)?;
        return Ok(Secrets { password: given.password.or(config.password), ..given });
    }
    let saved = app.with_store(move |store| store.connection(&id)?.ok_or_else(unknown)).await?;
    secrets::check(&saved.settings, new, &given)?;
    // Only what is needed is decrypted. The encryption key may have been lost.
    let password = match given.password {
        None => saved.password()?,
        given => given,
    };
    Ok(Secrets { password, ..given })
}

#[derive(Deserialize)]
pub struct Url {
    /// It may contain a password.
    url: Secret,
}

pub async fn parse_url(Json(body): Json<Url>) -> Result<Json<Form>> {
    let c = ConnConfig::from_url(body.url.expose()).map_err(ApiError::invalid)?;
    Ok(Json(Form {
        id: None,
        name: String::new(),
        host: c.host,
        port: c.port,
        database: c.database,
        user: c.user,
        password: c.password,
        ssl_mode: c.ssl_mode,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_does_not_print_its_password() {
        let form = json!({ "name": "shop", "host": "db", "port": 5432, "database": "shop",
            "user": "ana", "password": "hidden", "sslMode": "disable", "caCert": null,
            "readOnly": false, "color": null });
        let form: Form = serde_json::from_value(form).unwrap();
        let printed = format!("{form:?} {form:#?}");
        assert!(printed.contains("shop"), "{printed}");
        assert!(!printed.contains("hidden"), "{printed}");
    }
}
