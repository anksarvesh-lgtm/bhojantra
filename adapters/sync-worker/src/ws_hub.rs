//! Per-outlet SQLite-backed `SyncHubDO` Durable Object using Cloudflare's
//! **WebSocket Hibernation API** (`accept_web_socket` + `serialize_attachment`).
//!
//! - One instance per `outlet_id` (`SYNC_HUB.get_by_name(outlet_id)`).
//! - ZERO idle duration charges while sockets hibernate.
//! - Sends tiny `{ type: "changed", collections, cursor }` hints ONLY to sockets
//!   whose role/outlet are permitted to read those collections (zero PII on WS).
//! - Immediately closes sockets matching a revoked `uid` on `/revoke-uid`.

#![cfg(target_arch = "wasm32")]

use crate::permissions::can_read;
use crate::types::{Collection, Role, VerifiedIdentity};
use serde::{Deserialize, Serialize};
use worker::{
    durable_object, wasm_bindgen, DurableObject, Env, Request, Response, Result as WorkerResult,
    State, WebSocket, WebSocketIncomingMessage, WebSocketPair,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SocketMeta {
    uid: String,
    role: String,
    outlets: Vec<String>,
    outlet_id: String,
}

#[derive(Debug, Deserialize)]
struct BroadcastPayload {
    outlet_id: String,
    collections: Vec<String>,
    cursor: i64,
}

#[derive(Debug, Deserialize)]
struct RevokePayload {
    uid: String,
}

#[durable_object(websocket)]
pub struct SyncHubDO {
    state: State,
    _env: Env,
}

impl std::fmt::Debug for SyncHubDO {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncHubDO").finish_non_exhaustive()
    }
}

impl DurableObject for SyncHubDO {
    fn new(state: State, env: Env) -> Self {
        let storage = state.storage();
        drop(state.block_concurrency_while(async move {
            let _ = storage.sql().exec(
                "CREATE TABLE IF NOT EXISTS hub_meta (id INTEGER PRIMARY KEY CHECK (id = 1), last_cursor INTEGER NOT NULL DEFAULT 0)",
                None,
            );
            let _ = storage.sql().exec(
                "INSERT OR IGNORE INTO hub_meta (id, last_cursor) VALUES (1, 0)",
                None,
            );
            Ok(())
        }));
        Self { state, _env: env }
    }

    async fn fetch(&self, mut req: Request) -> WorkerResult<Response> {
        let method = req.method().to_string();
        let path = req.path();
        match (method.as_str(), path.as_str()) {
            ("GET", "/ws") => {
                let hdr = |k: &str| req.headers().get(k).ok().flatten().unwrap_or_default();
                let uid = hdr("x-sync-uid");
                let role = hdr("x-sync-role");
                let outlet_id = hdr("x-sync-outlet");
                let outlets_raw = hdr("x-sync-outlets");
                if uid.is_empty() || role.is_empty() || outlet_id.is_empty() {
                    return Response::error("missing socket identity headers", 401);
                }
                let outlets: Vec<String> =
                    serde_json::from_str(&outlets_raw).unwrap_or_default();
                let pair = WebSocketPair::new()?;
                let server = pair.server;
                let client = pair.client;
                let meta = SocketMeta {
                    uid: uid.clone(),
                    role: role.clone(),
                    outlets,
                    outlet_id,
                };
                server.serialize_attachment(&meta)?;
                let uid_tag = format!("uid:{uid}");
                self.state
                    .accept_websocket_with_tags(&server, &[uid_tag.as_str(), role.as_str()]);
                Response::from_websocket(client)
            }
            ("POST", "/broadcast") => {
                let payload: BroadcastPayload = req.json().await?;
                let _ = self.state.storage().sql().exec(
                    "UPDATE hub_meta SET last_cursor = MAX(last_cursor, ?1) WHERE id = 1",
                    Some(vec![(payload.cursor as f64).into()]),
                );
                let sockets = self.state.get_websockets();
                let mut sent = 0usize;
                for ws in sockets {
                    let Ok(Some(meta)) = ws.deserialize_attachment::<SocketMeta>() else {
                        continue;
                    };
                    let Some(role) = Role::parse_claim(&meta.role) else {
                        continue;
                    };
                    let id = VerifiedIdentity {
                        uid: meta.uid,
                        email: None,
                        email_verified: true,
                        sign_in_provider: String::new(),
                        role: Some(role),
                        outlets: meta.outlets,
                        iat: 0,
                        exp: i64::MAX,
                    };
                    let allowed_cols: Vec<&str> = payload
                        .collections
                        .iter()
                        .filter_map(|c| Collection::parse(c))
                        .filter(|col| can_read(&id, *col, &payload.outlet_id))
                        .map(Collection::table_name)
                        .collect();
                    if allowed_cols.is_empty() {
                        continue;
                    }
                    let msg = serde_json::json!({
                        "type": "changed",
                        "outlet_id": payload.outlet_id,
                        "collections": allowed_cols,
                        "cursor": payload.cursor
                    })
                    .to_string();
                    if ws.send_with_str(&msg).is_ok() {
                        sent += 1;
                    }
                }
                Response::from_json(&serde_json::json!({ "ok": true, "notified": sent }))
            }
            ("POST", "/revoke-uid") => {
                let payload: RevokePayload = req.json().await?;
                let tag = format!("uid:{}", payload.uid);
                let sockets = self.state.get_websockets_with_tag(&tag);
                let mut closed = 0usize;
                let msg = serde_json::json!({ "type": "session_revoked" }).to_string();
                for ws in sockets {
                    let _ = ws.send_with_str(&msg);
                    let _ = ws.close(Some(4401), Some("session_revoked"));
                    closed += 1;
                }
                Response::from_json(&serde_json::json!({ "ok": true, "closed": closed }))
            }
            _ => Response::error("not found", 404),
        }
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        msg: WebSocketIncomingMessage,
    ) -> WorkerResult<()> {
        if let WebSocketIncomingMessage::String(s) = msg {
            if s.trim() == "ping" {
                let _ = ws.send_with_str("{\"type\":\"pong\"}");
            }
        }
        Ok(())
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        code: usize,
        reason: String,
        _was_clean: bool,
    ) -> WorkerResult<()> {
        let _ = ws.close(Some(code as u16), Some(&reason));
        Ok(())
    }
}
