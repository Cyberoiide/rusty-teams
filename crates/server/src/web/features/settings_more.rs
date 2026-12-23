//! The settings the account keeps for chats, the organizations of the account, and what agents
//! may do over MCP. Theme and regional format stay in the browser.
//!
//! Hooks of every feature are in `mod.rs`; crates/server/web/README.md shows them.

use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use chatsvc::Tenant;
use mcp::{Access, AgentPolicy};
use serde_json::{Value, json};
use teams_core::{
    BoxFuture, ChatAccountSettings, ChatSettingChange, ChatSettingsDocument, EnterKeyBehavior,
    MessageDensity, Result, stored_chat_settings,
};

use super::for_engines;
use crate::web::WebState;
use crate::web::api::{error, json, refused, write_failed};
use crate::web::teams::Failure;

/// Where "Open in Teams" takes an organization.
const TEAMS_WEB: &str = "https://teams.microsoft.com/";
/// The path agents connect to on this server.
const MCP_PATH: &str = "/mcp";

pub struct Feature;

impl super::Feature for Feature {
    fn routes(&self) -> Router<Arc<WebState>> {
        Router::new()
            .route(
                "/api/settings/chats",
                get(chat_settings).put(save_chat_setting),
            )
            .route("/api/orgs", get(orgs))
            .route("/api/agent-status", get(agent_status))
    }
}

/// The engine calls of this feature.
pub trait Calls: Send + Sync {
    fn refresh_chat_settings(&self) -> BoxFuture<'_, Result<ChatSettingsDocument>>;
    fn save_chat_setting(
        &self,
        change: ChatSettingChange,
    ) -> BoxFuture<'_, Result<ChatSettingsDocument>>;
}
for_engines!(impl Calls {
    fn refresh_chat_settings(&self) -> BoxFuture<'_, Result<ChatSettingsDocument>> {
        Box::pin(self.refresh_chat_settings())
    }
    fn save_chat_setting(
        &self,
        change: ChatSettingChange,
    ) -> BoxFuture<'_, Result<ChatSettingsDocument>> {
        Box::pin(self.save_chat_setting(change))
    }
});

/// The engine; `None` before sign-in and in demo mode.
fn teams(state: &WebState) -> Option<Arc<dyn Calls>> {
    Some(state.engine.get()?.clone())
}

/// The policy `main.rs` gives the agent hub, told once at start.
#[derive(Default)]
struct Policy(OnceLock<AgentPolicy>);

pub fn set_agent_policy(state: &WebState, policy: AgentPolicy) {
    let _ = state.ext::<Policy>().0.set(policy);
}

fn settings_json(settings: &ChatAccountSettings) -> Value {
    json!({
        "read_receipts": settings.read_receipts,
        "message_density": match settings.message_density {
            MessageDensity::Comfy => "comfy",
            MessageDensity::Compact => "compact",
        },
        "enter_key": match settings.enter_key {
            EnterKeyBehavior::Send => "send",
            EnterKeyBehavior::NewLine => "new_line",
        },
    })
}

/// The one change a body asks for: `{"read_receipts": false}`, `{"message_density": "compact"}`
/// or `{"enter_key": "new_line"}`.
fn change_of(body: &Value) -> Option<ChatSettingChange> {
    let object = body.as_object().filter(|object| object.len() == 1)?;
    let (name, value) = object.iter().next()?;
    match (name.as_str(), value) {
        ("read_receipts", Value::Bool(on)) => Some(ChatSettingChange::ReadReceipts(*on)),
        ("message_density", Value::String(density)) => match density.as_str() {
            "comfy" => Some(ChatSettingChange::MessageDensity(MessageDensity::Comfy)),
            "compact" => Some(ChatSettingChange::MessageDensity(MessageDensity::Compact)),
            _ => None,
        },
        ("enter_key", Value::String(key)) => match key.as_str() {
            "send" => Some(ChatSettingChange::EnterKey(EnterKeyBehavior::Send)),
            "new_line" => Some(ChatSettingChange::EnterKey(EnterKeyBehavior::NewLine)),
            _ => None,
        },
        _ => None,
    }
}

/// What Teams has now, else what was read last with `"stale": true`; reading never writes to
/// the account.
async fn chat_settings(State(state): State<Arc<WebState>>) -> Response {
    let fresh = match teams(&state) {
        Some(teams) => teams.refresh_chat_settings().await.ok(),
        None => None,
    };
    let stale = fresh.is_none();
    let document = fresh.unwrap_or_else(|| stored_chat_settings(&state.store));
    let mut answer = settings_json(&document.settings());
    if stale {
        answer["stale"] = json!(true);
    }
    json(answer)
}

async fn save_chat_setting(State(state): State<Arc<WebState>>, body: Bytes) -> Response {
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(change) = change_of(&body) else {
        return error(StatusCode::BAD_REQUEST, "setting");
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.save_chat_setting(change).await {
        Ok(document) => json(settings_json(&document.settings())),
        Err(problem) => write_failed("chat setting", &problem),
    }
}

fn org_json(tenant: &Tenant) -> Value {
    // A tenant id is a GUID: anything else gets no link rather than an odd address.
    let link = tenant
        .id
        .chars()
        .all(|c| c.is_ascii_hexdigit() || c == '-')
        .then(|| format!("{TEAMS_WEB}?tenantId={}", tenant.id));
    json!({"id": tenant.id, "name": tenant.name, "guest": tenant.guest, "link": link})
}

/// Invented organizations for `--demo`.
fn demo_orgs() -> Vec<Tenant> {
    let org = |id: &str, name: &str, guest| Tenant {
        id: id.to_owned(),
        name: name.to_owned(),
        guest,
        home: !guest,
        user_id: None,
    };
    vec![
        org(
            "00000000-0000-4000-8000-00000000d001",
            "Northwind Labs",
            false,
        ),
        org(
            "00000000-0000-4000-8000-00000000d002",
            "Harbor Studio",
            true,
        ),
    ]
}

/// Listed only: the server has one signed-in account, so switching would move sync away from it.
async fn orgs(State(state): State<Arc<WebState>>) -> Response {
    let tenants = if state.demo {
        demo_orgs()
    } else {
        let Some(session) = state.session.get() else {
            return refused(Failure::NotSignedIn);
        };
        match chatsvc::list_tenants(session).await {
            Ok(tenants) => tenants,
            Err(chatsvc::Error::Session(inner)) if crate::needs_sign_in(&inner) => {
                return refused(Failure::NotSignedIn);
            }
            Err(chatsvc::Error::Session(inner)) => {
                log::warn!("web orgs failed: {}", crate::loggable_session(&inner));
                return refused(Failure::Teams);
            }
            Err(_) => {
                log::warn!("web orgs failed: chat service error");
                return refused(Failure::Teams);
            }
        }
    };
    json(json!({"orgs": tenants.iter().map(org_json).collect::<Vec<_>>()}))
}

/// Whether agents reach this server and what they may do. No token, nor any part of one.
async fn agent_status(State(state): State<Arc<WebState>>) -> Response {
    let policy = state.ext::<Policy>();
    let Some(policy) = policy.0.get() else {
        return json(json!({"mcp": null}));
    };
    json(json!({
        "mcp": policy.enabled,
        "path": MCP_PATH,
        "read_only": !policy.write,
        "chats": policy.chats == Access::All,
        "channels": policy.channels == Access::All,
        "write": policy.write,
        "calendar": policy.calendar,
        "transcripts": policy.transcripts,
    }))
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::Fake;
    use crate::web::testing::{
        demo_store, get, get_json, serve, start_demo, start_live, state_on, write,
    };

    #[test]
    fn a_change_names_one_known_setting() {
        assert_eq!(
            change_of(&json!({"read_receipts": false})),
            Some(ChatSettingChange::ReadReceipts(false))
        );
        assert_eq!(
            change_of(&json!({"message_density": "compact"})),
            Some(ChatSettingChange::MessageDensity(MessageDensity::Compact))
        );
        assert_eq!(
            change_of(&json!({"enter_key": "new_line"})),
            Some(ChatSettingChange::EnterKey(EnterKeyBehavior::NewLine))
        );
        for body in [
            json!({}),
            json!({"read_receipts": "false"}),
            json!({"message_density": "tiny"}),
            json!({"read_receipts": true, "enter_key": "send"}),
            json!({"up_arrow": "EDIT_LAST_MESSAGE"}),
            json!([true]),
        ] {
            assert_eq!(change_of(&body), None, "{body}");
        }
    }

    #[tokio::test]
    async fn chat_settings_come_from_the_store_without_teams() {
        let store = demo_store();
        let mut document = ChatSettingsDocument::default();
        document.apply(ChatSettingChange::MessageDensity(MessageDensity::Compact));
        document.apply(ChatSettingChange::ReadReceipts(false));
        teams_core::store_chat_settings(&store, &document).unwrap();
        let (addr, cookie) = serve(state_on(Arc::new(store))).await;
        let settings = get_json(addr, "/api/settings/chats", &cookie).await;
        assert_eq!(
            settings,
            json!({"read_receipts": false, "message_density": "compact", "enter_key": "send", "stale": true})
        );
    }

    #[tokio::test]
    async fn a_chat_setting_is_refused_without_teams_and_when_teams_refuses() {
        let (addr, cookie) = start_demo().await;
        let path = "/api/settings/chats";
        let (status, body) = write(addr, "PUT", path, &cookie, r#"{"read_receipts":false}"#).await;
        assert!(status.contains("503"), "{status}");
        assert!(body.contains("teams not signed in"), "{body}");
        let (status, _) = write(addr, "PUT", path, &cookie, r#"{"density":"x"}"#).await;
        assert!(status.contains("400"), "{status}");

        // The fake Teams has no chat settings: the write fails, and nothing changes here.
        let fake = Arc::new(Fake::default());
        let (addr, cookie, store) = start_live(&fake, SyncConfig::default()).await;
        let (status, _) = write(addr, "PUT", path, &cookie, r#"{"read_receipts":false}"#).await;
        assert!(status.contains("502"), "{status}");
        assert!(stored_chat_settings(&store).settings().read_receipts);
        let settings = get_json(addr, path, &cookie).await;
        assert_eq!(settings["read_receipts"], true);
        assert_eq!(settings["stale"], true, "the fake Teams could not be read");
    }

    #[tokio::test]
    async fn orgs_are_listed_with_their_teams_link() {
        let (addr, cookie) = start_demo().await;
        let orgs = get_json(addr, "/api/orgs", &cookie).await;
        assert_eq!(orgs["orgs"][0]["name"], "Northwind Labs");
        assert_eq!(orgs["orgs"][0]["guest"], false);
        assert_eq!(orgs["orgs"][1]["guest"], true);
        assert_eq!(
            orgs["orgs"][1]["link"],
            "https://teams.microsoft.com/?tenantId=00000000-0000-4000-8000-00000000d002"
        );
        let odd = org_json(&Tenant {
            id: "a/b?c".into(),
            name: "Odd".into(),
            guest: true,
            home: false,
            user_id: None,
        });
        assert_eq!(odd["link"], Value::Null);

        let (addr, cookie) = serve(state_on(Arc::new(demo_store()))).await;
        let (status, _, _) = get(addr, "/api/orgs", &cookie).await;
        assert!(status.contains("503"), "{status}");
    }

    #[tokio::test]
    async fn agent_status_says_read_only_and_never_the_token() {
        let state = state_on(Arc::new(demo_store()));
        let (addr, cookie) = serve(state.clone()).await;
        assert_eq!(
            get_json(addr, "/api/agent-status", &cookie).await,
            json!({"mcp": null})
        );
        set_agent_policy(&state, crate::server_policy(true));
        set_agent_policy(&state, crate::server_policy(false));
        let status = get_json(addr, "/api/agent-status", &cookie).await;
        assert_eq!(status["mcp"], true);
        assert_eq!(status["read_only"], true);
        assert_eq!(status["write"], false);
        assert_eq!(status["path"], "/mcp");
        assert!(!status.to_string().contains(&state.token));
    }
}
