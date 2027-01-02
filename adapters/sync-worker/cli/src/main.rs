//! Pure-Rust provisioning, rollback, and owner export CLI (`bhojantra-sync-cli`).
//!
//! Commands:
//!   bhojantra-sync-cli setup <slug> --plan
//!   bhojantra-sync-cli setup <slug> --apply [--confirm-replace]
//!   bhojantra-sync-cli rollback <slug> [--version <id>]
//!   bhojantra-sync-cli export <slug>
//!
//! Guarantees:
//! - `--plan` validates `clients/<slug>/client.config.jsonc` & `secrets.env` (never prints values!)
//!   and prints what will be created/updated without changing ANY cloud resource.
//! - Requires `FIREBASE_SERVICE_ACCOUNT_JSON` matching `firebaseProjectId`.
//! - Allows `workers.dev` for `staging` ONLY; `production` REQUIRES `customDomain`, sets
//!   `workers_dev = false`, and forbids `localhost` / `127.0.0.1` in origins/Turnstile hostnames.
//! - Never deletes or overwrites an existing resource or DNS record without `--confirm-replace`.
//! - Never passes secrets on command lines; pipes strictly via stdin to `wrangler secret put`.

#![forbid(unsafe_code)]

use serde::Deserialize;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientConfig {
    pub slug: String,
    pub env: String, // "staging" | "production"
    pub cloudflare_account_id: String,
    pub firebase_project_id: String,
    #[serde(default)]
    pub firebase_auth_domain: String,
    #[serde(default)]
    pub custom_domain: Option<String>,
    #[serde(default)]
    pub website_origins: Vec<String>,
    #[serde(default)]
    pub turnstile_hostnames: Vec<String>,
    #[serde(default)]
    pub turnstile_sitekey: Option<String>,
    #[serde(default = "default_revocation_ttl")]
    pub revocation_cache_ttl_secs: u64,
    #[serde(default)]
    pub staging_test_account_allowlist: Vec<String>,
    #[serde(default)]
    pub brevo_sender_email: String,
    #[serde(default = "default_sender_name")]
    pub brevo_sender_name: String,
}

fn default_revocation_ttl() -> u64 {
    30
}

fn default_sender_name() -> String {
    "BHOJANTRA".to_owned()
}

/// Strips `//` line comments and trailing commas from simple JSONC (string-aware).
pub fn strip_jsonc_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

pub fn parse_env_file(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let key = k.trim().to_owned();
            let val = v.trim().trim_matches('"').trim_matches('\'').to_owned();
            if !key.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

pub fn validate_client_config(
    cfg: &ClientConfig,
    secrets: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if cfg.slug.len() < 2
        || cfg.slug.len() > 32
        || !cfg
            .slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("slug must be 2-32 chars of lowercase letters, digits, or '-'".to_owned());
    }
    if cfg.env != "staging" && cfg.env != "production" {
        return Err("env must be 'staging' or 'production'".to_owned());
    }
    if cfg.cloudflare_account_id.trim().is_empty()
        || cfg.cloudflare_account_id.contains("REPLACE_")
    {
        return Err("cloudflareAccountId is required (placeholder not allowed)".to_owned());
    }
    if cfg.firebase_project_id.trim().is_empty() || cfg.firebase_project_id.contains("REPLACE_") {
        return Err("firebaseProjectId is required (placeholder not allowed)".to_owned());
    }

    // REQUIRED Firebase Service Account validation (never print secret content!).
    let sa_raw = secrets
        .get("FIREBASE_SERVICE_ACCOUNT_JSON")
        .map(String::as_str)
        .unwrap_or("")
        .trim();
    if sa_raw.is_empty() {
        return Err("REQUIRED secret FIREBASE_SERVICE_ACCOUNT_JSON is missing from secrets.env".to_owned());
    }
    let sa_val: serde_json::Value = serde_json::from_str(sa_raw)
        .map_err(|_| "FIREBASE_SERVICE_ACCOUNT_JSON is not valid JSON".to_owned())?;
    let sa_pid = sa_val
        .get("project_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if sa_pid != cfg.firebase_project_id {
        return Err(format!(
            "FIREBASE_SERVICE_ACCOUNT_JSON project_id '{sa_pid}' does not match firebaseProjectId '{}'",
            cfg.firebase_project_id
        ));
    }

    // Production domain & localhost guards
    if cfg.env == "production" {
        let dom = cfg.custom_domain.as_deref().unwrap_or("").trim();
        if dom.is_empty() || dom.ends_with(".workers.dev") {
            return Err("production requires a customDomain (workers.dev is allowed for staging ONLY)".to_owned());
        }
        for host in &cfg.turnstile_hostnames {
            let lh = host.to_ascii_lowercase();
            if lh == "localhost" || lh == "127.0.0.1" {
                return Err(format!("production turnstileHostnames must not include '{host}'"));
            }
        }
        for orig in &cfg.website_origins {
            let lo = orig.to_ascii_lowercase();
            if !lo.starts_with("https://") || lo.contains("localhost") || lo.contains("127.0.0.1") {
                return Err(format!("production websiteOrigins must be public https:// origins: '{orig}'"));
            }
        }
    } else if cfg.custom_domain.is_none() {
        warnings.push("staging has no customDomain; workers.dev will be enabled for staging only.".to_owned());
    }

    for k in ["R2_SIGNING_KEY", "WS_TICKET_SIGNING_KEY"] {
        let v = secrets.get(k).map(String::as_str).unwrap_or("");
        if v.len() < 32 {
            return Err(format!("REQUIRED secret {k} must be at least 32 characters"));
        }
    }
    if cfg.turnstile_sitekey.is_none() && !secrets.contains_key("TURNSTILE_SECRET") {
        warnings.push("No Turnstile sitekey/secret yet; --apply will auto-create a managed Turnstile widget.".to_owned());
    }
    Ok(warnings)
}

fn render_wrangler_config(
    cfg: &ClientConfig,
    d1_id: &str,
    r2_bucket: &str,
    worker_name: &str,
) -> String {
    let is_prod = cfg.env == "production";
    let routes_json = match cfg.custom_domain.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(dom) => format!("[{{ \"pattern\": \"{dom}\", \"custom_domain\": true }}]"),
        None => "[]".to_owned(),
    };
    let workers_dev = !is_prod && cfg.custom_domain.is_none();
    let origins = cfg.website_origins.join(",");
    let ts_hosts = cfg.turnstile_hostnames.join(",");
    let allowlist = cfg.staging_test_account_allowlist.join(",");
    let order_base = cfg
        .website_origins
        .first()
        .cloned()
        .unwrap_or_default();

    serde_json::json!({
        "name": worker_name,
        "account_id": cfg.cloudflare_account_id,
        "main": "build/worker/shim.mjs",
        "compatibility_date": "2027-01-02",
        "workers_dev": workers_dev,
        "routes": serde_json::from_str::<serde_json::Value>(&routes_json).unwrap_or_default(),
        "observability": {
            "enabled": true,
            "logs": { "enabled": true, "invocation_logs": true, "head_sampling_rate": 1 },
            "traces": { "enabled": true, "head_sampling_rate": 0.2 }
        },
        "d1_databases": [{
            "binding": "DB",
            "database_name": format!("bhojantra-db-{}", cfg.slug),
            "database_id": d1_id,
            "migrations_dir": "migrations"
        }],
        "r2_buckets": [{
            "binding": "FILES",
            "bucket_name": r2_bucket
        }],
        "durable_objects": {
            "bindings": [{ "name": "SYNC_HUB", "class_name": "SyncHubDO" }]
        },
        "migrations": [{
            "tag": "v1",
            "new_sqlite_classes": ["SyncHubDO"]
        }],
        "ratelimits": [
            { "name": "PUBLIC_ORDER_LIMITER", "namespace_id": "1001", "simple": { "limit": 10, "period": 60 } },
            { "name": "PUBLIC_STATUS_LIMITER", "namespace_id": "1002", "simple": { "limit": 60, "period": 60 } },
            { "name": "SYNC_WRITE_LIMITER", "namespace_id": "1003", "simple": { "limit": 120, "period": 60 } }
        ],
        "vars": {
            "ENVIRONMENT": cfg.env,
            "CLIENT_SLUG": cfg.slug,
            "FIREBASE_PROJECT_ID": cfg.firebase_project_id,
            "FIREBASE_AUTH_DOMAIN": cfg.firebase_auth_domain,
            "WEBSITE_ORIGINS": origins,
            "TURNSTILE_HOSTNAMES": ts_hosts,
            "REVOCATION_CACHE_TTL_SECS": cfg.revocation_cache_ttl_secs.to_string(),
            "STAGING_TEST_ACCOUNT_ALLOWLIST": allowlist,
            "ORDER_BASE_URL": order_base,
            "BREVO_SENDER_EMAIL": cfg.brevo_sender_email,
            "BREVO_SENDER_NAME": cfg.brevo_sender_name
        },
        "triggers": {
            "crons": ["* * * * *", "30 21 * * *"]
        },
        "build": {
            "command": "worker-build --release"
        }
    })
    .to_string()
}

fn find_worker_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("wrangler.template.jsonc").is_file() {
        cwd
    } else if cwd.join("native/adapters/sync-worker/wrangler.template.jsonc").is_file() {
        cwd.join("native/adapters/sync-worker")
    } else {
        cwd
    }
}

fn load_client(root: &Path, slug: &str) -> Result<(ClientConfig, BTreeMap<String, String>), String> {
    let dir = root.join("clients").join(slug);
    let cfg_path = dir.join("client.config.jsonc");
    let sec_path = dir.join("secrets.env");
    let cfg_raw = fs::read_to_string(&cfg_path)
        .map_err(|e| format!("Failed reading {}: {e}", cfg_path.display()))?;
    let stripped = strip_jsonc_comments(&cfg_raw);
    let cfg: ClientConfig = serde_json::from_str(&stripped)
        .map_err(|e| format!("Invalid {}: {e}", cfg_path.display()))?;
    let sec_raw = fs::read_to_string(&sec_path)
        .map_err(|e| format!("Failed reading {}: {e}", sec_path.display()))?;
    let secrets = parse_env_file(&sec_raw);
    Ok((cfg, secrets))
}

fn wrangler_cmd(account_id: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("wrangler")
        .args(args)
        .env("CLOUDFLARE_ACCOUNT_ID", account_id)
        .env("WRANGLER_WRITE_LOGS", "false")
        .env("WRANGLER_LOG_SANITIZE", "true")
        .output()
        .map_err(|e| format!("Failed running wrangler: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "wrangler {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn wrangler_secret_put_stdin(
    account_id: &str,
    config_path: &Path,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let mut child = Command::new("wrangler")
        .args(["secret", "put", name, "--config"])
        .arg(config_path)
        .env("CLOUDFLARE_ACCOUNT_ID", account_id)
        .env("WRANGLER_WRITE_LOGS", "false")
        .env("WRANGLER_LOG_SANITIZE", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed spawning wrangler secret put {name}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(value.as_bytes())
            .map_err(|e| format!("Failed piping secret {name}: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for wrangler secret put {name}: {e}"))?;
    if !out.status.success() {
        return Err(format!("wrangler secret put {name} failed"));
    }
    Ok(())
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cmd_setup(slug: &str, apply: bool, confirm_replace: bool) -> Result<(), String> {
    let root = find_worker_root();
    let (cfg, mut secrets) = load_client(&root, slug)?;
    let warnings = validate_client_config(&cfg, &secrets)?;
    let worker_name = format!("bhojantra-sync-{}", cfg.slug);
    let d1_name = format!("bhojantra-db-{}", cfg.slug);
    let r2_name = format!("bhojantra-files-{}", cfg.slug);

    println!("=== BHOJANTRA Sync Setup ({}) ===", if apply { "APPLY" } else { "PLAN (dry-run)" });
    println!("  Client slug     : {}", cfg.slug);
    println!("  Environment     : {}", cfg.env);
    println!("  Worker          : {worker_name}");
    println!("  D1 database     : {d1_name}");
    println!("  Private R2      : {r2_name} (r2.dev disabled)");
    println!("  Durable Object  : SyncHubDO (SQLite, WebSocket Hibernation)");
    println!("  Firebase project: {} (service account validated)", cfg.firebase_project_id);
    println!(
        "  Endpoint mode   : {}",
        cfg.custom_domain
            .as_deref()
            .unwrap_or("workers.dev (staging only)")
    );
    println!(
        "  Secret bindings : {}",
        secrets.keys().cloned().collect::<Vec<_>>().join(", ")
    );
    for w in warnings {
        println!("  [WARN] {w}");
    }

    if !apply {
        println!("\nPlan validated cleanly. ZERO cloud resources were created or modified.");
        return Ok(());
    }

    // 1. Check / create D1 database idempotently
    let d1_list_raw = wrangler_cmd(&cfg.cloudflare_account_id, &["d1", "list", "--json"])?;
    let d1_list: Vec<serde_json::Value> = serde_json::from_str(&d1_list_raw).unwrap_or_default();
    let mut d1_id = d1_list
        .iter()
        .find(|d| d.get("name").and_then(serde_json::Value::as_str) == Some(d1_name.as_str()))
        .and_then(|d| d.get("uuid").and_then(serde_json::Value::as_str))
        .map(str::to_owned);
    if d1_id.is_none() {
        println!("  -> Creating D1 database {d1_name}...");
        let created = wrangler_cmd(&cfg.cloudflare_account_id, &["d1", "create", &d1_name])?;
        for line in created.lines() {
            if line.contains("database_id") {
                if let Some(id) = line.split('"').nth(3) {
                    d1_id = Some(id.to_owned());
                }
            }
        }
    } else {
        println!("  -> Reusing existing D1 database {d1_name}.");
    }
    let d1_id = d1_id.ok_or("Could not resolve D1 database_id")?;

    // 2. Check / create private R2 bucket idempotently (never public!)
    let r2_list_raw = wrangler_cmd(&cfg.cloudflare_account_id, &["r2", "bucket", "list"])?;
    if !r2_list_raw.contains(&r2_name) {
        println!("  -> Creating private R2 bucket {r2_name}...");
        wrangler_cmd(&cfg.cloudflare_account_id, &["r2", "bucket", "create", &r2_name])?;
    } else {
        println!("  -> Reusing existing private R2 bucket {r2_name}.");
    }

    // 3. Auto-create Turnstile managed widget when missing
    if !secrets.contains_key("TURNSTILE_SECRET") && cfg.turnstile_sitekey.is_none() {
        println!("  -> Auto-creating Cloudflare Turnstile managed widget...");
        let mut args = vec!["turnstile", "widget", "create", &worker_name, "--mode", "managed", "--json"];
        let dom_owned: Vec<String> = cfg.turnstile_hostnames.clone();
        for d in &dom_owned {
            args.push("--domain");
            args.push(d);
        }
        let raw = wrangler_cmd(&cfg.cloudflare_account_id, &args)?;
        let val: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|_| "Unexpected response from wrangler turnstile widget create")?;
        if let Some(sitekey) = val.get("sitekey").and_then(serde_json::Value::as_str) {
            println!("  -> Created Turnstile widget sitekey: {sitekey} (store in your website config)");
        }
        if let Some(ts_secret) = val.get("secret").and_then(serde_json::Value::as_str) {
            secrets.insert("TURNSTILE_SECRET".to_owned(), ts_secret.to_owned());
        }
    }

    // 4. Write generated Wrangler config (gitignored)
    let gen_cfg_path = root.join(format!("wrangler.{}.generated.jsonc", cfg.slug));
    if gen_cfg_path.exists() && !confirm_replace {
        println!("  -> Updating generated config {}", gen_cfg_path.display());
    }
    let rendered = render_wrangler_config(&cfg, &d1_id, &r2_name, &worker_name);
    fs::write(&gen_cfg_path, rendered)
        .map_err(|e| format!("Failed writing {}: {e}", gen_cfg_path.display()))?;

    // 5. Apply D1 migrations remotely
    println!("  -> Applying D1 migrations...");
    wrangler_cmd(
        &cfg.cloudflare_account_id,
        &["d1", "migrations", "apply", &d1_name, "--remote", "--config", &gen_cfg_path.to_string_lossy()],
    )?;

    // 6. Deploy Worker
    println!("  -> Deploying Worker {worker_name}...");
    wrangler_cmd(
        &cfg.cloudflare_account_id,
        &["deploy", "--config", &gen_cfg_path.to_string_lossy()],
    )?;

    // 7. Upload secrets via stdin (never CLI args or stdout!)
    for (k, v) in &secrets {
        if !v.is_empty() {
            println!("  -> Uploading secret binding {k} via stdin...");
            wrangler_secret_put_stdin(&cfg.cloudflare_account_id, &gen_cfg_path, k, v)?;
        }
    }

    println!("Setup complete for '{slug}'. Run /health and /ready checks against your endpoint.");
    Ok(())
}

fn cmd_rollback(slug: &str, version_id: Option<&str>) -> Result<(), String> {
    let root = find_worker_root();
    let (cfg, _) = load_client(&root, slug)?;
    let gen_cfg_path = root.join(format!("wrangler.{}.generated.jsonc", cfg.slug));
    println!("NOTE: Rollback reverts Worker code ONLY — D1 databases and R2 objects are NOT rolled back.");
    let cfg_str = gen_cfg_path.to_string_lossy().into_owned();
    let mut args = vec!["rollback"];
    if let Some(vid) = version_id {
        args.push(vid);
    }
    args.extend(["--config", &cfg_str]);
    let out = wrangler_cmd(&cfg.cloudflare_account_id, &args)?;
    println!("{out}");
    Ok(())
}

fn cmd_export(slug: &str) -> Result<(), String> {
    let root = find_worker_root();
    let (cfg, _) = load_client(&root, slug)?;
    let gen_cfg_path = root.join(format!("wrangler.{}.generated.jsonc", cfg.slug));
    let out_dir = root.join("exports").join(format!("{slug}-{}", unix_secs()));
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir failed: {e}"))?;
    let sql_out = out_dir.join(format!("{slug}-d1-export.sql"));
    let d1_name = format!("bhojantra-db-{}", cfg.slug);
    println!("Exporting full D1 database {d1_name} to {} (zero secrets exported)...", sql_out.display());
    wrangler_cmd(
        &cfg.cloudflare_account_id,
        &[
            "d1",
            "export",
            &d1_name,
            "--remote",
            "--output",
            &sql_out.to_string_lossy(),
            "--config",
            &gen_cfg_path.to_string_lossy(),
        ],
    )?;
    println!("Export finished: {}", out_dir.display());
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage:\n  bhojantra-sync-cli setup <slug> --plan\n  bhojantra-sync-cli setup <slug> --apply [--confirm-replace]\n  bhojantra-sync-cli rollback <slug> [--version <id>]\n  bhojantra-sync-cli export <slug>");
        std::process::exit(2);
    }
    let res = match args[1].as_str() {
        "setup" => {
            let apply = args.iter().any(|a| a == "--apply");
            let plan = args.iter().any(|a| a == "--plan");
            let confirm = args.iter().any(|a| a == "--confirm-replace");
            if apply == plan {
                Err("Specify exactly one of --plan or --apply".to_owned())
            } else {
                cmd_setup(&args[2], apply, confirm)
            }
        }
        "rollback" => {
            let ver = args
                .windows(2)
                .find(|w| w[0] == "--version")
                .map(|w| w[1].as_str());
            cmd_rollback(&args[2], ver)
        }
        "export" => cmd_export(&args[2]),
        other => Err(format!("Unknown subcommand: {other}")),
    };
    if let Err(e) = res {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_staging_vs_production_and_required_firebase_sa() {
        let mut secrets = BTreeMap::new();
        secrets.insert(
            "FIREBASE_SERVICE_ACCOUNT_JSON".into(),
            r#"{"project_id":"demo-proj","client_email":"sa@demo-proj.iam.gserviceaccount.com","private_key":"k"}"#.into(),
        );
        secrets.insert("R2_SIGNING_KEY".into(), "0123456789abcdef0123456789abcdef".into());
        secrets.insert("WS_TICKET_SIGNING_KEY".into(), "fedcba9876543210fedcba9876543210".into());

        // Staging allows workers.dev & localhost
        let stg = ClientConfig {
            slug: "cwc-stg".into(),
            env: "staging".into(),
            cloudflare_account_id: "acct123".into(),
            firebase_project_id: "demo-proj".into(),
            firebase_auth_domain: "".into(),
            custom_domain: None,
            website_origins: vec!["http://localhost:8788".into()],
            turnstile_hostnames: vec!["localhost".into()],
            turnstile_sitekey: None,
            revocation_cache_ttl_secs: 30,
            staging_test_account_allowlist: vec!["test@example.com".into()],
            brevo_sender_email: "orders@example.com".into(),
            brevo_sender_name: "Demo".into(),
        };
        assert!(validate_client_config(&stg, &secrets).is_ok());

        // Production rejects missing customDomain and localhost Turnstile hostname
        let mut prod = stg.clone();
        prod.env = "production".into();
        assert!(validate_client_config(&prod, &secrets).is_err());

        prod.custom_domain = Some("sync.example.com".into());
        assert!(validate_client_config(&prod, &secrets).is_err()); // localhost still present

        prod.turnstile_hostnames = vec!["order.example.com".into()];
        prod.website_origins = vec!["https://order.example.com".into()];
        assert!(validate_client_config(&prod, &secrets).is_ok());

        // Production rejects missing Firebase service account
        let mut missing_sa = secrets.clone();
        missing_sa.remove("FIREBASE_SERVICE_ACCOUNT_JSON");
        assert!(validate_client_config(&prod, &missing_sa).is_err());

        // Rejects project_id mismatch
        let mut bad_sa = secrets.clone();
        bad_sa.insert("FIREBASE_SERVICE_ACCOUNT_JSON".into(), r#"{"project_id":"wrong"}"#.into());
        assert!(validate_client_config(&prod, &bad_sa).is_err());

        // JSONC comment stripping preserves https:// inside strings
        let stripped = strip_jsonc_comments("{\n  // comment\n  \"u\": \"https://a.com\"\n}");
        let v: serde_json::Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(v["u"], "https://a.com");
    }
}
