//! Features #59, #60 & #61 Hardened Payroll (Advances & TDS), Gratuity/Appraisal/Boarding
//! & Attendance Records Suite (dispatched ahead of `dispatch_hr_staff_ext`, `dispatch_hr_ops_ext`,
//! `dispatch_hr_ops`, and `dispatch_phase4`):
//! - #59 Payroll with advances & TDS:
//!   - `POST/GET /v1/hr/advances` (disburse salary advance w/ journal `Dr 1250 / Cr 1000`, balance tracking).
//!   - Hardened `POST /v1/hr/payroll-runs/execute`: outlet RBAC, `YYYY-MM` validation,
//!     duplicate `(outlet_id, month_key)` guard (`409`), real advance deduction,
//!     per-employee `SalarySlipRecord` storage, balanced journal splitting `2200 Net Salary Payable`,
//!     `2210 TDS Payable`, and `1250 Staff Advances Receivable`.
//!   - `GET /v1/hr/payroll-runs/{id}/slips`.
//! - #60 Gratuity, performance review & joining/exit checklists:
//!   - Hardened `POST /v1/hrms/gratuity/calc` (rejects negative basic/cap `422`).
//!   - Persistent `POST/GET /v1/hrms/appraisals` (scores via `score_kra_appraisal`, stores rating).
//!   - Persistent `POST /v1/hrms/boarding/create` (kind validation, duplicate guard `409`),
//!     `GET /v1/hrms/boarding`, `POST /v1/hrms/boarding/{emp_id}/toggle`.
//! - #61 Attendance records & summary (alongside comp-off & tenure in `hr_ops_routes`):
//!   - Filtered RBAC `GET /v1/hr/attendance-logs` (`emp_code`, `outlet_id`, `mode`, `from`, `to`).
//!   - `POST /v1/hr/attendance-logs` (HR/management manual punch or correction log).
//!   - `GET /v1/hr/attendance/summary` (distinct days present & counts per employee).
//! Persists atomically to `bhojantra_hr_lifecycle_ext.json` (DDL mirror: migration 059).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, AttendanceLogRow, JournalEntryRow, LedgerLineRow, PayrollRunRow};
use bhojantra_core::hrms_phase4::{
    compute_gratuity_paise, compute_payroll_slip, score_kra_appraisal, BoardingTemplate, KraGoal,
    PayBasis, PayrollSlipInput, DEFAULT_GRATUITY_CAP_PAISE,
};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalaryAdvanceRow {
    pub id: String,
    pub employee_id: String,
    pub outlet_id: String,
    pub amount_paise: i64,
    pub recovered_paise: i64,
    pub reason: String,
    pub journal_id: Option<String>,
    pub issued_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalarySlipRecord {
    pub run_id: String,
    pub outlet_id: String,
    pub month_key: String,
    pub employee_id: String,
    pub emp_code: String,
    pub gross_paise: i64,
    pub deductions_paise: i64,
    pub advance_deducted_paise: i64,
    pub remaining_advance_paise: i64,
    pub tds_paise: i64,
    pub net_pay_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppraisalRecord {
    pub id: String,
    pub employee_id: String,
    pub outlet_id: String,
    pub period: String,
    pub score_x100: i64,
    pub rating: String,
    pub goals: Vec<KraGoal>,
    pub notes: String,
    pub reviewer_id: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HrLifecycleExtState {
    pub advances: BTreeMap<String, SalaryAdvanceRow>,
    pub slips: Vec<SalarySlipRecord>,
    pub appraisals: Vec<AppraisalRecord>,
    pub boarding: Vec<BoardingTemplate>,
}

impl HrLifecycleExtState {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_valid_month_key(mk: &str) -> bool {
    let b = mk.as_bytes();
    b.len() == 7
        && b[4] == b'-'
        && mk[0..4].parse::<u32>().is_ok_and(|y| (2000..=2100).contains(&y))
        && mk[5..7].parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
}

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string()
}

fn can_manage_hr(role: bhojantra_core::models::Role) -> bool {
    role.can("manage_hr") || role.is_global_access()
}

fn rating_band(score_x100: i64) -> &'static str {
    if score_x100 >= 425 { "outstanding" }
    else if score_x100 >= 350 { "exceeds" }
    else if score_x100 >= 250 { "meets" }
    else { "needs_improvement" }
}

impl ServerState {
    pub(crate) fn dispatch_hr_lifecycle_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #59 Advances & Payroll
            ("GET", "/v1/hr/advances") => return Some(self.hl_list_advances(req, now)),
            ("POST", "/v1/hr/advances") => return Some(self.hl_create_advance(req, now)),
            ("POST", "/v1/hr/payroll-runs/execute") => return Some(self.hl_run_payroll(req, now)),
            // #60 Gratuity, Appraisals & Persistent Boarding
            ("POST", "/v1/hrms/gratuity/calc") => return Some(self.hl_gratuity(req, now)),
            ("GET", "/v1/hrms/appraisals") => return Some(self.hl_list_appraisals(req, now)),
            ("POST", "/v1/hrms/appraisals") => return Some(self.hl_create_appraisal(req, now)),
            ("POST", "/v1/hrms/boarding/create") => return Some(self.hl_create_boarding(req, now)),
            ("GET", "/v1/hrms/boarding") => return Some(self.hl_list_boarding(req, now)),
            // #61 Attendance Logs & Summary
            ("GET", "/v1/hr/attendance-logs") => return Some(self.hl_list_attendance(req, now)),
            ("POST", "/v1/hr/attendance-logs") => return Some(self.hl_record_attendance(req, now)),
            ("GET", "/v1/hr/attendance/summary") => return Some(self.hl_attendance_summary(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/hr/payroll-runs/") {
            if let Some(id) = rest.strip_suffix("/slips") {
                if m == "GET" && !id.is_empty() {
                    return Some(self.hl_get_run_slips(req, id, now));
                }
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/hrms/boarding/") {
            if let Some(emp_id) = rest.strip_suffix("/toggle") {
                if m == "POST" && !emp_id.is_empty() {
                    return Some(self.hl_toggle_boarding(req, emp_id, now));
                }
            }
        }
        None
    }

    // ── #59 Advances & Payroll Execution ─────────────────────────────────────

    fn hl_advance_balance(&self, emp_id: &str) -> i64 {
        self.hr_lifecycle_ext.advances.values()
            .filter(|a| a.employee_id == emp_id)
            .map(|a| (a.amount_paise - a.recovered_paise).max(0))
            .sum()
    }

    fn hl_list_advances(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let eid = query_param(req, "employee_id");
        let rows: Vec<&SalaryAdvanceRow> = self.hr_lifecycle_ext.advances.values()
            .filter(|a| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &a.outlet_id, &self.rbac_policy))
            .filter(|a| eid.map_or(true, |e| a.employee_id == e))
            .collect();
        let outstanding: i64 = rows.iter().map(|a| (a.amount_paise - a.recovered_paise).max(0)).sum();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "total_outstanding_paise": outstanding, "advances": rows }))
    }

    fn hl_create_advance(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(emp) = self.tools.employees.get(&emp_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if !emp.active {
            return HttpResponse::json("409 Conflict", json!({ "error": "EMPLOYEE_INACTIVE" }));
        }
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        if amount <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ADVANCE_AMOUNT" }));
        }
        let post_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(true);
        let mut journal_id = None;
        if post_journal {
            let today = date_ist(now);
            let jid = new_uuid_v7();
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: jid.clone(), outlet_id: emp.outlet_id.clone(), month_key: today[0..7].to_owned(),
                entry_date: today, reference: format!("ADV-{}", emp.emp_code),
                memo: format!("Salary advance to {}", emp.full_name),
                lines: vec![
                    LedgerLineRow { account_head: "1250 Staff Advances Receivable".into(), debit_paise: amount, credit_paise: 0 },
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: 0, credit_paise: amount },
                ],
                actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
            journal_id = Some(jid);
        }
        let row = SalaryAdvanceRow {
            id: format!("ADV-{}", new_uuid_v7().to_ascii_uppercase()),
            employee_id: emp_id.clone(),
            outlet_id: emp.outlet_id.clone(),
            amount_paise: amount,
            recovered_paise: 0,
            reason: clean(v.get("reason").and_then(Value::as_str).unwrap_or("Staff advance"), 160),
            journal_id,
            issued_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.hr_lifecycle_ext.advances.insert(row.id.clone(), row.clone());
        let bal = self.hl_advance_balance(&emp_id);
        self.log_audit(&sess.user_id, "hr.advance_issue", &row.id, &emp.outlet_id, now, &format!("amt={amount}"));
        HttpResponse::json("201 Created", json!({ "advance": row, "balance_paise": bal }))
    }

    fn hl_run_payroll(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let month_key = clean(v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12"), 7);
        if !is_valid_month_key(&month_key) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        if self.tools.is_period_locked(&outlet_id, &month_key) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        if self.tools.payroll_runs.iter().any(|r| r.outlet_id == outlet_id && r.month_key == month_key) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_PAYROLL_RUN", "month_key": month_key }));
        }
        let max_adv_pct_bps = v.get("max_advance_deduction_pct_bps").and_then(Value::as_i64).unwrap_or(10_000).clamp(0, 10_000);
        let run_id = new_uuid_v7();
        let active_emps: Vec<_> = self.tools.employees.values()
            .filter(|e| e.active && e.outlet_id == outlet_id)
            .cloned()
            .collect();
        let (mut gross, mut ded, mut tds, mut adv_total, mut net) = (0i64, 0i64, 0i64, 0i64, 0i64);
        let mut run_slips = Vec::with_capacity(active_emps.len());
        let mut recoveries: Vec<(String, i64)> = Vec::new();
        for emp in &active_emps {
            let adv_bal = self.hl_advance_balance(&emp.id);
            let max_adv_ded = ((i128::from(emp.monthly_ctc_paise) * i128::from(max_adv_pct_bps)) / 10_000) as i64;
            let slip = compute_payroll_slip(&PayrollSlipInput {
                emp_id: emp.id.clone(),
                basis: PayBasis::Monthly,
                base_rate_paise: emp.monthly_ctc_paise,
                units_worked: 1,
                components: vec![],
                additional_earnings_paise: 0,
                additional_penalties_paise: 0,
                arrears_paise: 0,
                advance_balance_paise: adv_bal,
                max_advance_deduction_paise: max_adv_ded,
                annual_verified_exemptions_paise: 0,
            });
            gross += slip.gross_paise;
            ded += slip.component_deductions_paise;
            tds += slip.monthly_tds_paise;
            adv_total += slip.advance_deducted_paise;
            net += slip.net_pay_paise;
            if slip.advance_deducted_paise > 0 {
                recoveries.push((emp.id.clone(), slip.advance_deducted_paise));
            }
            run_slips.push(SalarySlipRecord {
                run_id: run_id.clone(), outlet_id: outlet_id.clone(), month_key: month_key.clone(),
                employee_id: emp.id.clone(), emp_code: emp.emp_code.clone(),
                gross_paise: slip.gross_paise, deductions_paise: slip.component_deductions_paise,
                advance_deducted_paise: slip.advance_deducted_paise,
                remaining_advance_paise: slip.remaining_advance_paise,
                tds_paise: slip.monthly_tds_paise, net_pay_paise: slip.net_pay_paise,
            });
        }
        if gross > 0 {
            let mut lines = vec![
                LedgerLineRow { account_head: "5200 Payroll Expense".into(), debit_paise: gross, credit_paise: 0 },
            ];
            let net_credit = gross - tds - adv_total;
            if net_credit > 0 {
                lines.push(LedgerLineRow { account_head: "2200 Payroll Payable".into(), debit_paise: 0, credit_paise: net_credit });
            }
            if tds > 0 {
                lines.push(LedgerLineRow { account_head: "2210 TDS Payable".into(), debit_paise: 0, credit_paise: tds });
            }
            if adv_total > 0 {
                lines.push(LedgerLineRow { account_head: "1250 Staff Advances Receivable".into(), debit_paise: 0, credit_paise: adv_total });
            }
            let entry_date = format!("{month_key}-28");
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: month_key.clone(),
                entry_date, reference: format!("PAY-{run_id}"), memo: "Payroll v2 run".to_owned(),
                lines, actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }
        // Apply advance recoveries FIFO after journal succeeds
        for (emp_id, mut left) in recoveries {
            for adv in self.hr_lifecycle_ext.advances.values_mut().filter(|a| a.employee_id == emp_id) {
                if left <= 0 { break; }
                let open = (adv.amount_paise - adv.recovered_paise).max(0);
                let take = open.min(left);
                adv.recovered_paise += take;
                left -= take;
            }
        }
        let run = PayrollRunRow {
            id: run_id.clone(), outlet_id: outlet_id.clone(), month_key: month_key.clone(),
            employee_count: active_emps.len(), gross_paise: gross,
            deductions_paise: ded, tds_paise: tds, net_paise: net,
            run_by: sess.user_id.clone(), created_unix: now,
        };
        self.tools.payroll_runs.push(run.clone());
        self.hr_lifecycle_ext.slips.extend(run_slips.clone());
        self.log_audit(&sess.user_id, "hr.payroll_run", &run_id, &outlet_id, now, &format!("month={month_key};gross={gross};adv={adv_total};tds={tds}"));
        HttpResponse::json("201 Created", json!({ "payroll_run": run, "advance_deducted_total_paise": adv_total, "slips_count": run_slips.len() }))
    }

    fn hl_get_run_slips(&self, req: &HttpRequest, run_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let slips: Vec<&SalarySlipRecord> = self.hr_lifecycle_ext.slips.iter().filter(|s| s.run_id == run_id).collect();
        if slips.is_empty() && !self.tools.payroll_runs.iter().any(|r| r.id == run_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "PAYROLL_RUN_NOT_FOUND" }));
        }
        HttpResponse::json("200 OK", json!({ "run_id": run_id, "count": slips.len(), "slips": slips }))
    }

    // ── #60 Gratuity, Appraisals & Persistent Boarding Checklists ────────────

    fn hl_gratuity(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let basic = v.get("last_drawn_basic_paise").and_then(Value::as_i64).unwrap_or(-1);
        let years = v.get("completed_years").and_then(Value::as_u64).unwrap_or(0) as u32;
        let cap = v.get("cap_paise").and_then(Value::as_i64).unwrap_or(DEFAULT_GRATUITY_CAP_PAISE);
        if basic < 0 || cap < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GRATUITY_INPUT" }));
        }
        let gratuity = compute_gratuity_paise(basic, years, cap);
        HttpResponse::json("200 OK", json!({ "eligible": years >= 5, "completed_years": years, "gratuity_paise": gratuity }))
    }

    fn hl_create_appraisal(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(emp) = self.tools.employees.get(&emp_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        let goals: Vec<KraGoal> = v.get("goals").cloned().and_then(|x| serde_json::from_value::<Vec<KraGoal>>(x).ok()).unwrap_or_default();
        let score_x100 = match score_kra_appraisal(&goals) {
            Ok(s) => s,
            Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
        };
        let rec = AppraisalRecord {
            id: format!("APR-{}", new_uuid_v7().to_ascii_uppercase()),
            employee_id: emp_id,
            outlet_id: emp.outlet_id.clone(),
            period: clean(v.get("period").and_then(Value::as_str).unwrap_or("FY26-27"), 24),
            score_x100,
            rating: rating_band(score_x100).to_owned(),
            goals,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 300),
            reviewer_id: sess.user_id.clone(),
            created_unix: now,
        };
        self.hr_lifecycle_ext.appraisals.push(rec.clone());
        self.log_audit(&sess.user_id, "hr.appraisal_create", &rec.id, &emp.outlet_id, now, &format!("score={score_x100}"));
        HttpResponse::json("201 Created", json!({ "appraisal": rec }))
    }

    fn hl_list_appraisals(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let eid = query_param(req, "employee_id");
        let list: Vec<&AppraisalRecord> = self.hr_lifecycle_ext.appraisals.iter()
            .filter(|a| eid.map_or(true, |e| a.employee_id == e))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "appraisals": list }))
    }

    fn hl_create_boarding(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(tmpl) = serde_json::from_slice::<BoardingTemplate>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_BOARDING" }));
        };
        if tmpl.kind != "onboarding" && tmpl.kind != "separation" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BOARDING_KIND" }));
        }
        if tmpl.emp_id.trim().is_empty() || tmpl.activities.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EMP_AND_ACTIVITIES_REQUIRED" }));
        }
        if self.hr_lifecycle_ext.boarding.iter().any(|b| b.emp_id == tmpl.emp_id && b.kind == tmpl.kind) {
            return HttpResponse::json("409 Conflict", json!({ "error": "BOARDING_ALREADY_EXISTS" }));
        }
        let pct = tmpl.progress_pct();
        let mandatory_ok = tmpl.mandatory_complete();
        let emp_id = tmpl.emp_id.clone();
        self.phase4.boarding.push(tmpl.clone());
        self.hr_lifecycle_ext.boarding.push(tmpl);
        self.log_audit(&sess.user_id, "hr.boarding_create", &emp_id, "*", now, &format!("pct={pct}"));
        HttpResponse::json("201 Created", json!({ "progress_pct": pct, "mandatory_complete": mandatory_ok }))
    }

    fn hl_list_boarding(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let kind_f = query_param(req, "kind");
        let list: Vec<Value> = self.hr_lifecycle_ext.boarding.iter()
            .filter(|b| kind_f.map_or(true, |k| b.kind.eq_ignore_ascii_case(k)))
            .map(|b| json!({
                "kind": b.kind, "emp_id": b.emp_id,
                "progress_pct": b.progress_pct(),
                "mandatory_complete": b.mandatory_complete(),
                "activities": b.activities,
            }))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "checklists": list }))
    }

    fn hl_toggle_boarding(&mut self, req: &HttpRequest, emp_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let title = v.get("title").and_then(Value::as_str).unwrap_or("");
        let Some(tmpl) = self.hr_lifecycle_ext.boarding.iter_mut().find(|b| b.emp_id == emp_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BOARDING_NOT_FOUND" }));
        };
        let Some(act) = tmpl.activities.iter_mut().find(|a| a.title.eq_ignore_ascii_case(title)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACTIVITY_NOT_FOUND" }));
        };
        act.completed = !act.completed;
        let done = act.completed;
        let pct = tmpl.progress_pct();
        let mand = tmpl.mandatory_complete();
        // Mirror into phase4.boarding
        if let Some(p4) = self.phase4.boarding.iter_mut().find(|b| b.emp_id == emp_id) {
            if let Some(a) = p4.activities.iter_mut().find(|a| a.title.eq_ignore_ascii_case(title)) {
                a.completed = done;
            }
        }
        self.log_audit(&sess.user_id, "hr.boarding_toggle", emp_id, "*", now, &format!("{title}={done}"));
        HttpResponse::json("200 OK", json!({ "emp_id": emp_id, "title": title, "completed": done, "progress_pct": pct, "mandatory_complete": mand }))
    }

    // ── #61 Attendance Logs & Summary ────────────────────────────────────────

    fn hl_list_attendance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let emp_f = query_param(req, "emp_code");
        let mode_f = query_param(req, "mode");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let logs: Vec<&AttendanceLogRow> = self.tools.attendance_logs.iter()
            .filter(|l| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &l.outlet_id, &self.rbac_policy))
            .filter(|l| oid.map_or(true, |x| l.outlet_id == x))
            .filter(|l| emp_f.map_or(true, |e| l.emp_code.eq_ignore_ascii_case(e)))
            .filter(|l| mode_f.map_or(true, |md| l.mode.eq_ignore_ascii_case(md)))
            .filter(|l| {
                if from.is_none() && to.is_none() { return true; }
                let d = date_ist(l.timestamp_unix);
                from.map_or(true, |f| d.as_str() >= f) && to.map_or(true, |t| d.as_str() <= t)
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": logs.len(), "logs": logs }))
    }

    fn hl_record_attendance(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) && !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_OR_MANAGER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = clean(v.get("emp_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if emp_code.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EMP_CODE_REQUIRED" }));
        }
        let row = AttendanceLogRow {
            id: format!("ATT-{}", new_uuid_v7().to_ascii_uppercase()),
            emp_code: emp_code.clone(),
            outlet_id: outlet_id.clone(),
            mode: "manual".to_owned(),
            similarity_x1000: 0,
            timestamp_unix: v.get("timestamp_unix").and_then(Value::as_u64).unwrap_or(now),
        };
        self.tools.attendance_logs.push(row.clone());
        self.log_audit(&sess.user_id, "hr.attendance_manual", &row.id, &outlet_id, now, &emp_code);
        HttpResponse::json("201 Created", json!({ "log": row }))
    }

    fn hl_attendance_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let mut by_emp: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut punches: BTreeMap<String, usize> = BTreeMap::new();
        for l in &self.tools.attendance_logs {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &l.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| l.outlet_id != x) { continue; }
            by_emp.entry(l.emp_code.clone()).or_default().insert(date_ist(l.timestamp_unix));
            *punches.entry(l.emp_code.clone()).or_insert(0) += 1;
        }
        let summary: Vec<Value> = by_emp.into_iter().map(|(code, days)| {
            json!({ "emp_code": code, "days_present": days.len(), "total_punches": punches.get(&code).copied().unwrap_or(0) })
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": summary.len(), "summary": summary }))
    }
}
