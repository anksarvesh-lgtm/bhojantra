//! Encrypted Backup Jobs, Password-Locked Portable Exports, 15-Min User-Bound
//! Download Links, Schedule Config, Retention Pruning, and Safe Founder/Owner
//! Restore (dry-run + confirmation + reason + automatic pre-restore snapshot).

use crate::backends::{BackupRecord, HttpRequest, HttpResponse, ServerState};
use crate::backup::{
    decrypt_backup_aead, default_backup_iterations, encrypt_backup_aead, format_backup_filename,
    is_safe_backup_name, lock_backup_with_password, redact_backup_json, validate_restore_payload,
    ADMIN_BLOCKED_TABLES, BACKUP_CRON_IST, BACKUP_KEEP_PRE_RESTORE, BACKUP_LINK_TTL_SECS,
    BACKUP_RETENTION_DAYS,
};
use crate::tools::{query_param, ToolsDb};
use bhojantra_core::brand;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::qr::token_from_32_bytes;
use bhojantra_core::security::{hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupDownloadToken {
    pub backup_id: String,
    pub bound_user_id: String,
    pub expires_at_unix: u64,
    pub used_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSchedule {
    pub enabled: bool,
    pub cron_ist: String,
    pub retention_days: u32,
    pub keep_pre_restore: usize,
    pub last_run_unix: Option<u64>,
    pub updated_by: Option<String>,
}

impl Default for BackupSchedule {
    fn default() -> Self {
        Self {
            enabled: true,
            cron_ist: BACKUP_CRON_IST.to_owned(),
            retention_days: BACKUP_RETENTION_DAYS,
            keep_pre_restore: BACKUP_KEEP_PRE_RESTORE,
            last_run_unix: None,
            updated_by: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupManagerState {
    pub schedule: BackupSchedule,
    pub download_tokens: BTreeMap<String, BackupDownloadToken>,
}

impl ServerState {
    pub(crate) fn dispatch_backup_ops(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/backups/schedule") => self.bk_get_schedule(req, now),
            ("PUT", "/v1/backups/schedule") => self.bk_put_schedule(req, now),
            ("GET", "/v1/backups/download") => self.bk_download(req, now),
            ("POST", "/v1/backups/prune") => self.bk_prune(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/backups/") {
                    if let Some(id) = rest.strip_suffix("/download-link") {
                        if m == "POST" {
                            return Some(self.bk_issue_download_link(req, id, now));
                        }
                    } else if !rest.contains('/') && m == "DELETE" {
                        return Some(self.bk_delete(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    pub(crate) fn build_backup_snapshot(&self, scope: &str, outlet_id: Option<&str>) -> Value {
        let mut snap = if scope == "outlet" {
            let oid = outlet_id.unwrap_or("out-main");
            let outlets: BTreeMap<_, _> = self
                .outlets
                .iter()
                .filter(|(k, _)| k.as_str() == oid)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let orders: BTreeMap<_, _> = self
                .orders
                .iter()
                .filter(|(_, o)| o.outlet_id == oid)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let cash: Vec<_> = self
                .cash_entries
                .iter()
                .filter(|c| c.outlet_id == oid)
                .cloned()
                .collect();
            json!({
                "brand": brand::APP_NAME,
                "scope": "outlet",
                "outlet_id": oid,
                "blocked_tables_omitted": ADMIN_BLOCKED_TABLES,
                "outlets": outlets,
                "orders": orders,
                "cash_entries": cash,
            })
        } else {
            json!({
                "brand": brand::APP_NAME,
                "scope": "global",
                "outlets": self.outlets,
                "orders": self.orders,
                "cash_entries": self.cash_entries,
                "tools": self.tools,
                "accounts": self.auth.accounts,
                "sessions": self.auth.sessions,
            })
        };
        redact_backup_json(&mut snap);
        snap
    }

    pub(crate) fn create_backup_record_internal(
        &mut self,
        actor_id: &str,
        scope: &str,
        outlet_id: Option<&str>,
        now: u64,
    ) -> Result<(String, BackupRecord), &'static str> {
        let code = if scope == "pre_restore" {
            "PRERESTORE"
        } else {
            outlet_id
                .and_then(|oid| self.outlets.get(oid))
                .map(|o| o.code.as_str())
                .unwrap_or("ALL")
        };
        let file_name = format_backup_filename(code, now);
        if !is_safe_backup_name(&file_name) {
            return Err("UNSAFE_BACKUP_NAME");
        }
        let payload = self.build_backup_snapshot(scope, outlet_id).to_string();
        let (envelope, ciphertext_hex) = encrypt_backup_aead(
            &self.cfg.backup_enc_key,
            payload.as_bytes(),
            &format!("{now}Z"),
        )?;
        let id = new_uuid_v7();
        let rec = BackupRecord {
            id: id.clone(),
            envelope,
            ciphertext_hex,
            created_unix: now,
        };
        self.backups.push(rec.clone());
        // Write encrypted archive to disk if BHOJANTRA_DATA_DIR is configured
        if let Some(ref data_path) = self.data_path {
            if let Some(parent) = data_path.parent() {
                let dir = parent.join("backups");
                let _ = std::fs::create_dir_all(&dir);
                let enc_path = dir.join(&file_name);
                if let Ok(raw) = serde_json::to_vec(&rec) {
                    let _ = std::fs::write(enc_path, raw);
                }
            }
        }
        self.log_audit(actor_id, "backup.create", &id, outlet_id.unwrap_or("*"), now, scope);
        Ok((file_name, rec))
    }

    pub(crate) fn handle_backups_create_v2(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_manage_backups() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "BACKUP_FORBIDDEN" }));
        }
        let opts: Value = if req.body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}))
        };
        let requested_scope = opts.get("scope").and_then(Value::as_str).unwrap_or("global");
        if requested_scope == "global" && !sess.role.is_global_access() {
            // Outlet-scoped Admin defaults strictly to outlet scope
            let oid = opts.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
            return match self.create_backup_record_internal(&sess.user_id, "outlet", Some(oid), now) {
                Ok((file_name, rec)) => HttpResponse::json(
                    "201 Created",
                    json!({ "id": rec.id, "file_name": file_name, "scope": "outlet", "envelope": rec.envelope, "ciphertext_hex": rec.ciphertext_hex }),
                ),
                Err(code) => HttpResponse::json("500 Internal Server Error", json!({ "error": code })),
            };
        }
        let oid = opts.get("outlet_id").and_then(Value::as_str);
        if let Some(pw) = opts.get("password").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let payload = self.build_backup_snapshot(requested_scope, oid).to_string();
            let iters = default_backup_iterations(self.cfg.production_mode);
            return match lock_backup_with_password(pw, payload.as_bytes(), iters) {
                Ok(locked) => {
                    self.log_audit(&sess.user_id, "backup.create_locked", "portable", "*", now, "pbkdf2_aes256gcm");
                    HttpResponse::json("201 Created", json!({ "locked_archive": locked }))
                }
                Err(code) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            };
        }
        match self.create_backup_record_internal(&sess.user_id, requested_scope, oid, now) {
            Ok((file_name, rec)) => {
                self.backup_mgr.schedule.last_run_unix = Some(now);
                HttpResponse::json(
                    "201 Created",
                    json!({
                        "id": rec.id,
                        "file_name": file_name,
                        "scope": requested_scope,
                        "envelope": rec.envelope,
                        "ciphertext_hex": rec.ciphertext_hex,
                    }),
                )
            }
            Err(code) => HttpResponse::json("500 Internal Server Error", json!({ "error": code })),
        }
    }

    pub(crate) fn handle_backups_restore_v2(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_manage_backups() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "BACKUP_FORBIDDEN" }));
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        // Mode A: Full snapshot restore (strictly Founder/Owner, dry-run or RESTORE + reason + pre-restore safety snapshot)
        if let Some(snap_id) = payload.get("backup_id").and_then(Value::as_str) {
            if !sess.role.is_global_access() {
                return HttpResponse::json(
                    "403 Forbidden",
                    json!({ "error": "FOUNDER_OR_OWNER_REQUIRED_FOR_RESTORE" }),
                );
            }
            let dry_run = payload.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let confirm = payload.get("confirm").and_then(Value::as_str).unwrap_or("");
            let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("").trim();
            if !dry_run {
                if confirm.trim() != "RESTORE" {
                    return HttpResponse::json("400 Bad Request", json!({ "error": "TYPE_RESTORE_TO_CONFIRM" }));
                }
                if reason.len() < 5 {
                    return HttpResponse::json("400 Bad Request", json!({ "error": "REASON_MIN_5_CHARS" }));
                }
            }
            let Some(rec) = self.backups.iter().find(|b| b.id == snap_id).cloned() else {
                return HttpResponse::json("404 Not Found", json!({ "error": "BACKUP_NOT_FOUND" }));
            };
            let plaintext = match decrypt_backup_aead(
                &self.cfg.backup_enc_key,
                &rec.envelope.nonce_hex,
                &rec.ciphertext_hex,
                &rec.envelope.mac_hex,
            ) {
                Ok(p) => p,
                Err(code) => return HttpResponse::json("400 Bad Request", json!({ "error": code })),
            };
            let Ok(doc) = serde_json::from_slice::<Value>(&plaintext) else {
                return HttpResponse::json("400 Bad Request", json!({ "error": "CORRUPT_BACKUP_JSON" }));
            };
            let restored_orders = doc.get("orders").and_then(Value::as_object).map_or(0, |m| m.len());
            if dry_run {
                return HttpResponse::json(
                    "200 OK",
                    json!({ "ok": true, "mode": "dry_run", "backup_id": snap_id, "orders_matched": restored_orders, "bytes": plaintext.len() }),
                );
            }
            // Take automatic pre-restore safety snapshot first
            let safety = self.create_backup_record_internal(&sess.user_id, "pre_restore", None, now).ok();
            // Non-destructive merge of ToolsDb categories/items/suppliers/etc. (preserves append-only audit logs & accounts)
            let mut merged_categories = 0usize;
            if let Some(tools_val) = doc.get("tools") {
                if let Ok(parsed_tools) = serde_json::from_value::<ToolsDb>(tools_val.clone()) {
                    for (k, v) in parsed_tools.categories {
                        if !self.tools.categories.contains_key(&k) {
                            self.tools.categories.insert(k, v);
                            merged_categories += 1;
                        }
                    }
                    for (k, v) in parsed_tools.menu_items {
                        self.tools.menu_items.entry(k).or_insert(v);
                    }
                    for (k, v) in parsed_tools.suppliers {
                        self.tools.suppliers.entry(k).or_insert(v);
                    }
                    for (k, v) in parsed_tools.customers {
                        self.tools.customers.entry(k).or_insert(v);
                    }
                }
            }
            self.log_audit(&sess.user_id, "backup.restore", snap_id, "*", now, reason);
            return HttpResponse::json(
                "200 OK",
                json!({
                    "ok": true,
                    "mode": "restored",
                    "backup_id": snap_id,
                    "pre_restore_snapshot_id": safety.map(|(_, r)| r.id),
                    "orders_matched": restored_orders,
                    "categories_merged": merged_categories,
                }),
            );
        }

        // Mode B: Direct AEAD ciphertext verification (kept backwards compatible)
        let mac = payload.get("mac_hex").and_then(Value::as_str).unwrap_or("");
        if let (Some(ct), Some(nonce)) = (
            payload.get("ciphertext_hex").and_then(Value::as_str),
            payload.get("nonce_hex").and_then(Value::as_str),
        ) {
            return match decrypt_backup_aead(&self.cfg.backup_enc_key, nonce, ct, mac) {
                Ok(plaintext) => {
                    self.log_audit(&sess.user_id, "backup.restore", "snapshot", "*", now, "aes256gcm_verified");
                    HttpResponse::json(
                        "200 OK",
                        json!({ "verified": true, "cipher": "AES-256-GCM", "bytes": plaintext.len() }),
                    )
                }
                Err(code) => HttpResponse::json("400 Bad Request", json!({ "error": code })),
            };
        }
        let raw = payload.get("payload_json").and_then(Value::as_str).unwrap_or("");
        match validate_restore_payload(&self.cfg.backup_enc_key, raw.as_bytes(), mac) {
            Ok(()) => {
                self.log_audit(&sess.user_id, "backup.restore", "snapshot", "*", now, "verified");
                HttpResponse::json("200 OK", json!({ "verified": true, "bytes": raw.len() }))
            }
            Err(code) => HttpResponse::json("400 Bad Request", json!({ "error": code })),
        }
    }

    fn bk_issue_download_link(&mut self, req: &HttpRequest, backup_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_manage_backups() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "BACKUP_FORBIDDEN" }));
        }
        if !self.backups.iter().any(|b| b.id == backup_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "BACKUP_NOT_FOUND" }));
        }
        let mut entropy = [0u8; 32];
        if getrandom::getrandom(&mut entropy).is_err() {
            return HttpResponse::json("500 Internal Server Error", json!({ "error": "CSPRNG_FAILED" }));
        }
        let raw = token_from_32_bytes(entropy);
        let hash = hex_encode(&sha256(raw.as_bytes()));
        let exp = now.saturating_add(BACKUP_LINK_TTL_SECS);
        self.backup_mgr.download_tokens.insert(
            hash,
            BackupDownloadToken {
                backup_id: backup_id.to_owned(),
                bound_user_id: sess.user_id,
                expires_at_unix: exp,
                used_count: 0,
            },
        );
        HttpResponse::json(
            "201 Created",
            json!({
                "token": raw,
                "url": format!("/v1/backups/download?token={raw}"),
                "expires_at_unix": exp,
                "ttl_secs": BACKUP_LINK_TTL_SECS,
            }),
        )
    }

    fn bk_download(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let tok = query_param(req, "token").unwrap_or("");
        if tok.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "DOWNLOAD_TOKEN_REQUIRED" }));
        }
        let hash = hex_encode(&sha256(tok.as_bytes()));
        let Some(entry) = self.backup_mgr.download_tokens.get_mut(&hash) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DOWNLOAD_TOKEN_INVALID" }));
        };
        if entry.bound_user_id != sess.user_id {
            return HttpResponse::json("403 Forbidden", json!({ "error": "LINK_BOUND_TO_OTHER_USER" }));
        }
        if now > entry.expires_at_unix {
            return HttpResponse::json("410 Gone", json!({ "error": "DOWNLOAD_LINK_EXPIRED" }));
        }
        entry.used_count += 1;
        let bid = entry.backup_id.clone();
        let used = entry.used_count;
        let Some(rec) = self.backups.iter().find(|b| b.id == bid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BACKUP_NOT_FOUND" }));
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "id": rec.id,
                "download_count": used,
                "envelope": rec.envelope,
                "ciphertext_hex": rec.ciphertext_hex,
                "sha256_hex": hex_encode(&sha256(rec.ciphertext_hex.as_bytes())),
            }),
        )
    }

    fn bk_prune(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OR_OWNER_REQUIRED" }));
        }
        let cutoff = now.saturating_sub(u64::from(self.backup_mgr.schedule.retention_days) * 86_400);
        let before = self.backups.len();
        self.backups.retain(|b| b.created_unix >= cutoff);
        self.backup_mgr.download_tokens.retain(|_, t| t.expires_at_unix >= now);
        let removed = before - self.backups.len();
        self.log_audit(&sess.user_id, "backup.prune", "retention", "*", now, &removed.to_string());
        HttpResponse::json(
            "200 OK",
            json!({ "ok": true, "removed": removed, "remaining": self.backups.len(), "retention_days": self.backup_mgr.schedule.retention_days }),
        )
    }

    fn bk_delete(&mut self, req: &HttpRequest, backup_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OR_OWNER_REQUIRED" }));
        }
        let before = self.backups.len();
        self.backups.retain(|b| b.id != backup_id);
        if self.backups.len() == before {
            return HttpResponse::json("404 Not Found", json!({ "error": "BACKUP_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "backup.delete", backup_id, "*", now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": backup_id }))
    }

    fn bk_get_schedule(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_manage_backups() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "BACKUP_FORBIDDEN" }));
        }
        HttpResponse::json("200 OK", json!({ "schedule": self.backup_mgr.schedule }))
    }

    fn bk_put_schedule(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OR_OWNER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(en) = v.get("enabled").and_then(Value::as_bool) {
            self.backup_mgr.schedule.enabled = en;
        }
        if let Some(c) = v.get("cron_ist").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            self.backup_mgr.schedule.cron_ist = c.trim().to_owned();
        }
        if let Some(d) = v.get("retention_days").and_then(Value::as_u64) {
            self.backup_mgr.schedule.retention_days = (d as u32).clamp(7, 365);
        }
        if let Some(k) = v.get("keep_pre_restore").and_then(Value::as_u64) {
            self.backup_mgr.schedule.keep_pre_restore = (k as usize).clamp(1, 20);
        }
        self.backup_mgr.schedule.updated_by = Some(sess.user_id.clone());
        let cron_copy = self.backup_mgr.schedule.cron_ist.clone();
        self.log_audit(&sess.user_id, "backup.schedule_update", "singleton", "*", now, &cron_copy);
        HttpResponse::json("200 OK", json!({ "schedule": self.backup_mgr.schedule }))
    }
}
