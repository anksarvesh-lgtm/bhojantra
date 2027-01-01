//! HR Employees, Leaves (`NoSelf`), Warnings, Grievances, Payroll v2 Runs (posts ledger),
//! Attendance Logs, Central Approvals, Ops Tasks, Audit Logs, Trusted Devices Revoke,
//! Outlets / Per-Outlet Capabilities & Workspace Settings.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    ApprovalRow, EmployeeRow, GrievanceRow, JournalEntryRow, LeaveRequestRow, LedgerLineRow,
    OpsTaskRow, PayrollRunRow, TrustedDeviceRow, WarningRow,
};
use bhojantra_core::hrms_phase4::{compute_payroll_slip, PayBasis, PayrollSlipInput};
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::models::OutletCapabilities;
use bhojantra_core::rbac;
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_hr_ops(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/hr/employees") => self.hr_list_emp(req, now),
            ("POST", "/v1/hr/employees") => self.hr_create_emp(req, now),
            ("GET", "/v1/hr/leaves") => self.hr_list_leaves(req, now),
            ("POST", "/v1/hr/leaves") => self.hr_create_leave(req, now),
            ("GET", "/v1/hr/warnings") => self.hr_list_warnings(req, now),
            ("POST", "/v1/hr/warnings") => self.hr_create_warning(req, now),
            ("GET", "/v1/hr/grievances") => self.hr_list_grievances(req, now),
            ("POST", "/v1/hr/grievances") => self.hr_create_grievance(req, now),
            ("GET", "/v1/hr/payroll-runs") => self.hr_list_payroll(req, now),
            ("POST", "/v1/hr/payroll-runs/execute") => self.hr_run_payroll(req, now),
            ("GET", "/v1/hr/attendance-logs") => self.hr_list_attendance(req, now),
            ("GET", "/v1/ops/approvals") => self.ops_list_approvals(req, now),
            ("POST", "/v1/ops/approvals") => self.ops_create_approval(req, now),
            ("GET", "/v1/ops/tasks") => self.ops_list_tasks(req, now),
            ("POST", "/v1/ops/tasks") => self.ops_create_task(req, now),
            ("GET", "/v1/ops/audit-logs") => self.ops_list_audit(req, now),
            ("GET", "/v1/devices") => self.dev_list(req, now),
            ("POST", "/v1/devices") => self.dev_register(req, now),
            ("GET", "/v1/outlets") => self.out_list(req, now),
            ("GET", "/v1/settings") => self.set_get(req, now),
            ("PUT", "/v1/settings") => self.set_put(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/hr/employees/") {
                    if m == "PATCH" { return Some(self.hr_patch_emp(req, id, now)); }
                } else if let Some(rest) = p.strip_prefix("/v1/hr/leaves/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" { return Some(self.hr_decide_leave(req, id, now)); }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/hr/grievances/") {
                    if m == "PATCH" { return Some(self.hr_patch_grievance(req, id, now)); }
                } else if let Some(rest) = p.strip_prefix("/v1/ops/approvals/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" { return Some(self.ops_decide_approval(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/ops/tasks/") {
                    if let Some(id) = rest.strip_suffix("/toggle") {
                        if m == "PATCH" { return Some(self.ops_toggle_task(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/devices/") {
                    if let Some(id) = rest.strip_suffix("/revoke") {
                        if m == "POST" { return Some(self.dev_revoke(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/outlets/") {
                    if let Some(id) = rest.strip_suffix("/capabilities") {
                        if m == "GET" { return Some(self.out_get_caps(req, id, now)); }
                        if m == "PUT" { return Some(self.out_put_caps(req, id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn hr_list_emp(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "employees": self.tools.employees.values().collect::<Vec<_>>() }))
    }

    fn hr_create_emp(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = EmployeeRow {
            id: new_uuid_v7(),
            emp_code: v.get("emp_code").and_then(Value::as_str).unwrap_or("EMP-NEW").to_owned(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            full_name: v.get("full_name").and_then(Value::as_str).unwrap_or("Staff").to_owned(),
            designation: v.get("designation").and_then(Value::as_str).unwrap_or("Staff").to_owned(),
            role: v.get("role").and_then(Value::as_str).unwrap_or("Employee").to_owned(),
            monthly_ctc_paise: v.get("monthly_ctc_paise").and_then(Value::as_i64).unwrap_or(2_500_000),
            annual_leave_cap: v.get("annual_leave_cap").and_then(Value::as_u64).unwrap_or(18) as u32,
            leaves_used: 0,
            face_consent: v.get("face_consent").and_then(Value::as_bool).unwrap_or(false),
            biometric_revoked: false,
            active: true,
        };
        self.tools.employees.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "employee": row }))
    }

    fn hr_patch_emp(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(emp) = self.tools.employees.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if let Some(b) = v.get("biometric_revoked").and_then(Value::as_bool) { emp.biometric_revoked = b; }
        if let Some(b) = v.get("active").and_then(Value::as_bool) { emp.active = b; }
        if let Some(c) = v.get("monthly_ctc_paise").and_then(Value::as_i64) { emp.monthly_ctc_paise = c.max(0); }
        HttpResponse::json("200 OK", json!({ "employee": emp }))
    }

    fn hr_list_leaves(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "leaves": self.tools.leaves.values().collect::<Vec<_>>() }))
    }

    fn hr_create_leave(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = LeaveRequestRow {
            id: new_uuid_v7(),
            employee_id: v.get("employee_id").and_then(Value::as_str).unwrap_or("").to_owned(),
            requester_user_id: sess.user_id,
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            leave_type: v.get("leave_type").and_then(Value::as_str).unwrap_or("casual").to_owned(),
            days: v.get("days").and_then(Value::as_u64).unwrap_or(1) as u32,
            start_date: v.get("start_date").and_then(Value::as_str).unwrap_or("2027-01-05").to_owned(),
            end_date: v.get("end_date").and_then(Value::as_str).unwrap_or("2027-01-05").to_owned(),
            reason: v.get("reason").and_then(Value::as_str).unwrap_or("").to_owned(),
            status: "pending".to_owned(),
            decided_by: None,
        };
        self.tools.leaves.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "leave": row }))
    }

    fn hr_decide_leave(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = v.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let Some((req_uid, emp_id, days)) = self.tools.leaves.get(id).map(|l| (l.requester_user_id.clone(), l.employee_id.clone(), l.days)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "LEAVE_NOT_FOUND" }));
        };
        if !rbac::can_approve_request(sess.role, &sess.user_id, &req_uid) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if let Some(l) = self.tools.leaves.get_mut(id) {
            l.status = if approve { "approved" } else { "rejected" }.to_owned();
            l.decided_by = Some(sess.user_id.clone());
        }
        if approve {
            if let Some(emp) = self.tools.employees.get_mut(&emp_id) {
                emp.leaves_used = emp.leaves_used.saturating_add(days);
            }
        }
        HttpResponse::json("200 OK", json!({ "leave": self.tools.leaves.get(id) }))
    }

    fn hr_list_warnings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "warnings": self.tools.warnings }))
    }

    fn hr_create_warning(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = WarningRow {
            id: new_uuid_v7(),
            employee_id: v.get("employee_id").and_then(Value::as_str).unwrap_or("").to_owned(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            severity: v.get("severity").and_then(Value::as_str).unwrap_or("verbal").to_owned(),
            message: v.get("message").and_then(Value::as_str).unwrap_or("").to_owned(),
            issued_by: sess.user_id,
            issued_unix: now,
        };
        self.tools.warnings.push(row.clone());
        HttpResponse::json("201 Created", json!({ "warning": row }))
    }

    fn hr_list_grievances(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "grievances": self.tools.grievances.values().collect::<Vec<_>>() }))
    }

    fn hr_create_grievance(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = GrievanceRow {
            id: new_uuid_v7(),
            employee_id: v.get("employee_id").and_then(Value::as_str).unwrap_or("").to_owned(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            subject: v.get("subject").and_then(Value::as_str).unwrap_or("").to_owned(),
            status: "open".to_owned(),
            resolution_note: String::new(),
        };
        self.tools.grievances.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "grievance": row }))
    }

    fn hr_patch_grievance(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(g) = self.tools.grievances.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "GRIEVANCE_NOT_FOUND" }));
        };
        if let Some(s) = v.get("status").and_then(Value::as_str) { g.status = s.to_owned(); }
        if let Some(n) = v.get("resolution_note").and_then(Value::as_str) { g.resolution_note = n.to_owned(); }
        HttpResponse::json("200 OK", json!({ "grievance": g }))
    }

    fn hr_list_payroll(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "payroll_runs": self.tools.payroll_runs }))
    }

    fn hr_run_payroll(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_hr") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let month_key = v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12").to_owned();
        if self.tools.is_period_locked(&outlet_id, &month_key) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let mut gross = 0i64;
        let mut ded = 0i64;
        let mut tds = 0i64;
        let mut net = 0i64;
        let mut count = 0usize;
        for emp in self.tools.employees.values().filter(|e| e.active && e.outlet_id == outlet_id) {
            count += 1;
            let slip = compute_payroll_slip(&PayrollSlipInput {
                emp_id: emp.id.clone(),
                basis: PayBasis::Monthly,
                base_rate_paise: emp.monthly_ctc_paise,
                units_worked: 1,
                components: vec![],
                additional_earnings_paise: 0,
                additional_penalties_paise: 0,
                arrears_paise: 0,
                advance_balance_paise: 0,
                max_advance_deduction_paise: 0,
                annual_verified_exemptions_paise: 0,
            });
            gross += slip.gross_paise;
            ded += slip.component_deductions_paise;
            tds += slip.monthly_tds_paise;
            net += slip.net_pay_paise;
        }
        let run = PayrollRunRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            employee_count: count,
            gross_paise: gross,
            deductions_paise: ded,
            tds_paise: tds,
            net_paise: net,
            run_by: sess.user_id.clone(),
            created_unix: now,
        };
        if gross > 0 {
            let entry_date = format!("{month_key}-28");
            let _ = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(),
                outlet_id: outlet_id.clone(),
                month_key,
                entry_date,
                reference: format!("PAY-{}", run.id),
                memo: "Payroll v2 run".to_owned(),
                lines: vec![
                    LedgerLineRow { account_head: "5200 Payroll Expense".into(), debit_paise: gross, credit_paise: 0 },
                    LedgerLineRow { account_head: "2200 Payroll & TDS Payable".into(), debit_paise: 0, credit_paise: gross },
                ],
                actor_id: sess.user_id,
                created_unix: now,
            });
        }
        self.tools.payroll_runs.push(run.clone());
        HttpResponse::json("201 Created", json!({ "payroll_run": run }))
    }

    fn hr_list_attendance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "logs": self.tools.attendance_logs }))
    }

    fn ops_list_approvals(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "approvals": self.tools.approvals.values().collect::<Vec<_>>() }))
    }

    fn ops_create_approval(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = ApprovalRow {
            id: new_uuid_v7(),
            kind: v.get("kind").and_then(Value::as_str).unwrap_or("override").to_owned(),
            reference: v.get("reference").and_then(Value::as_str).unwrap_or("").to_owned(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            requester_user_id: sess.user_id,
            summary: v.get("summary").and_then(Value::as_str).unwrap_or("").to_owned(),
            status: "pending".to_owned(),
            decided_by: None,
            created_unix: now,
        };
        self.tools.approvals.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "approval": row }))
    }

    fn ops_decide_approval(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = v.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let Some(req_uid) = self.tools.approvals.get(id).map(|a| a.requester_user_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "APPROVAL_NOT_FOUND" }));
        };
        if !rbac::can_approve_request(sess.role, &sess.user_id, &req_uid) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if let Some(a) = self.tools.approvals.get_mut(id) {
            a.status = if approve { "approved" } else { "rejected" }.to_owned();
            a.decided_by = Some(sess.user_id);
        }
        HttpResponse::json("200 OK", json!({ "approval": self.tools.approvals.get(id) }))
    }

    fn ops_list_tasks(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "tasks": self.tools.ops_tasks.values().collect::<Vec<_>>() }))
    }

    fn ops_create_task(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = OpsTaskRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            title: v.get("title").and_then(Value::as_str).unwrap_or("Task").to_owned(),
            due_hhmm: v.get("due_hhmm").and_then(Value::as_str).unwrap_or("18:00").to_owned(),
            assigned_role: v.get("assigned_role").and_then(Value::as_str).unwrap_or("Manager").to_owned(),
            completed: false,
        };
        self.tools.ops_tasks.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "task": row }))
    }

    fn ops_toggle_task(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(t) = self.tools.ops_tasks.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TASK_NOT_FOUND" }));
        };
        t.completed = !t.completed;
        HttpResponse::json("200 OK", json!({ "task": t }))
    }

    fn ops_list_audit(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "count": self.audit_logs.len(), "logs": self.audit_logs }))
    }

    fn dev_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "devices": self.tools.devices.values().collect::<Vec<_>>() }))
    }

    fn dev_register(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = TrustedDeviceRow {
            id: new_uuid_v7(),
            user_id: sess.user_id,
            label: v.get("label").and_then(Value::as_str).unwrap_or("POS Terminal").to_owned(),
            fingerprint_hash: v.get("fingerprint_hash").and_then(Value::as_str).unwrap_or("").to_owned(),
            last_seen_unix: now,
            revoked: false,
        };
        self.tools.devices.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "device": row }))
    }

    fn dev_revoke(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Some(dev) = self.tools.devices.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DEVICE_NOT_FOUND" }));
        };
        dev.revoked = true;
        let target_uid = dev.user_id.clone();
        let revoked_sessions = self.auth.revoke_all_user_sessions(&target_uid);
        self.log_audit(&sess.user_id, "device.revoke", id, "*", now, &revoked_sessions.to_string());
        HttpResponse::json("200 OK", json!({ "revoked": true, "revoked_sessions": revoked_sessions }))
    }

    fn out_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "outlets": self.outlets.values().collect::<Vec<_>>() }))
    }

    fn out_get_caps(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(caps) = self.outlet_capabilities.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "outlet_id": id, "capabilities": caps }))
    }

    fn out_put_caps(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(caps) = serde_json::from_slice::<OutletCapabilities>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_CAPABILITIES" }));
        };
        self.outlet_capabilities.insert(id.to_owned(), caps.clone());
        self.log_audit(&sess.user_id, "outlet.capabilities_update", id, id, now, "updated");
        HttpResponse::json("200 OK", json!({ "outlet_id": id, "capabilities": caps }))
    }

    fn set_get(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "settings": self.tools.settings }))
    }

    fn set_put(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(new_set) = serde_json::from_slice::<crate::tools::WorkspaceSettingsRow>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_SETTINGS" }));
        };
        self.rbac_policy = new_set.rbac_policy.clone();
        self.tools.settings = new_set;
        self.log_audit(&sess.user_id, "settings.update", "workspace", "*", now, "updated");
        HttpResponse::json("200 OK", json!({ "settings": self.tools.settings }))
    }
}
