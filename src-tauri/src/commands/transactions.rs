//! Bank statement import, matching, and bulk cotisation assignment commands.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, State};

use crate::db::{map_member, seed_year, MEMBER_SELECT};
use crate::models::Member;
use crate::services::bank_matcher::{
    ai_config_info, analyze_transactions, check_ai_health,
    preview_bank_statement as service_preview_bank_statement, AiDecisionConfigInfo,
    BankAnalysisSummary, BankStatementPreview, BankTransactionRow,
};
use crate::services::cotisation_engine::{
    ensure_member_period_entries, load_periods, record_payment,
};
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyTransactionItem {
    pub member_id: String,
    pub period_id: String,
    pub amount: f64,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyTransactionsResult {
    pub applied_transactions: usize,
    pub updated_cells: usize,
    pub total_amount: f64,
}

#[tauri::command]
pub fn get_ai_decision_config() -> AiDecisionConfigInfo {
    ai_config_info()
}

#[tauri::command]
pub fn check_ai_decision_health() -> AiDecisionConfigInfo {
    check_ai_health()
}

#[tauri::command]
pub fn preview_bank_statement(
    path: String,
    sheet: Option<String>,
) -> Result<BankStatementPreview, String> {
    service_preview_bank_statement(&path, sheet.as_deref())
}

#[tauri::command]
pub fn analyze_bank_transactions(
    app: AppHandle,
    state: State<'_, AppState>,
    year: i32,
    transactions: Vec<BankTransactionRow>,
    use_ai: Option<bool>,
) -> Result<BankAnalysisSummary, String> {
    if state.current_member_id().is_some() {
        return Err("Action réservée au personnel autorisé.".into());
    }
    let (members, periods) = {
        let conn = state.db.lock();
        let year_id = seed_year(&conn, year).map_err(|e| e.to_string())?;
        let periods = load_periods(&conn, &year_id)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {MEMBER_SELECT} FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id ORDER BY m.last_name, m.first_name"
            ))
            .map_err(|e| e.to_string())?;
        let members: Vec<Member> = stmt
            .query_map([], map_member)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        (members, periods)
    };

    let summary = analyze_transactions(
        year,
        &transactions,
        &members,
        &periods,
        use_ai.unwrap_or(true),
        |done, total| {
            let pct = if total == 0 {
                100
            } else {
                ((done * 100) / total).min(100)
            };
            let _ = app.emit(
                "transactions://progress",
                serde_json::json!({ "done": done, "total": total, "percent": pct }),
            );
        },
    );

    Ok(summary)
}

#[tauri::command]
pub fn apply_bank_transactions(
    app: AppHandle,
    state: State<'_, AppState>,
    year: i32,
    items: Vec<ApplyTransactionItem>,
) -> Result<ApplyTransactionsResult, String> {
    if state.current_member_id().is_some() {
        return Err("Action réservée au personnel autorisé.".into());
    }
    if items.is_empty() {
        return Err("Aucune transaction validée à appliquer.".into());
    }

    let conn = state.db.lock();
    let year_id = seed_year(&conn, year).map_err(|e| e.to_string())?;
    let monthly_amount: f64 = conn
        .query_row(
            "SELECT monthly_amount FROM contribution_years WHERE id = ?1",
            [&year_id],
            |r| r.get(0),
        )
        .unwrap_or(20.0);

    // Aggregate multiple transactions belonging to the same (member_id, period_id)
    let mut grouped: HashMap<(String, String), (f64, Vec<String>)> = HashMap::new();
    let mut total_amount = 0.0_f64;
    let mut applied_transactions = 0usize;

    for it in &items {
        if it.member_id.trim().is_empty() || it.period_id.trim().is_empty() || it.amount <= 0.0 {
            continue;
        }
        let entry = grouped
            .entry((it.member_id.clone(), it.period_id.clone()))
            .or_insert_with(|| (0.0, Vec::new()));
        entry.0 += it.amount;
        if let Some(n) = it.note.as_deref().filter(|s| !s.trim().is_empty()) {
            entry.1.push(n.trim().to_string());
        }
        total_amount += it.amount;
        applied_transactions += 1;
    }

    let total_cells = grouped.len();
    let _ = app.emit(
        "transactions://apply-progress",
        serde_json::json!({ "done": 0, "total": total_cells, "percent": 2, "phase": "Mise à jour des cotisations…" }),
    );
    let mut updated_cells = 0usize;
    for ((member_id, period_id), (sum_amount, notes)) in grouped {
        ensure_member_period_entries(&conn, &member_id, &year_id, monthly_amount)?;
        let existing_paid: f64 = conn
            .query_row(
                "SELECT COALESCE(amount_paid, 0) FROM member_period_entries WHERE member_id = ?1 AND period_id = ?2",
                rusqlite::params![&member_id, &period_id],
                |r| r.get(0),
            )
            .unwrap_or(0.0);
        // Replace existing value with the statement total for this period (idempotent — never accumulate across re-imports)
        let changed = (existing_paid - sum_amount).abs() > 0.0001;
        let combined_note = if notes.is_empty() {
            Some("Import relevé bancaire".to_string())
        } else {
            Some(notes.join(" | "))
        };
        if changed {
            record_payment(&conn, &member_id, &period_id, sum_amount)?;
        }
        if let Some(note_txt) = combined_note.as_deref() {
            let _ = conn.execute(
                "UPDATE member_period_entries SET note = ?1 WHERE member_id = ?2 AND period_id = ?3",
                rusqlite::params![note_txt, &member_id, &period_id],
            );
        }
        updated_cells += 1;
        if updated_cells % 25 == 0 || updated_cells == total_cells {
            let pct = ((updated_cells * 90) / total_cells.max(1)).clamp(5, 90);
            let _ = app.emit(
                "transactions://apply-progress",
                serde_json::json!({
                    "done": updated_cells,
                    "total": total_cells,
                    "percent": pct,
                    "phase": format!("Mise à jour des périodes ({updated_cells} / {total_cells})…")
                }),
            );
        }
    }

    let _ = app.emit(
        "transactions://apply-progress",
        serde_json::json!({ "done": total_cells, "total": total_cells, "percent": 95, "phase": "Synchronisation temps réel…" }),
    );

    crate::commands::note(
        &state,
        &conn,
        "transactions",
        "apply",
        format!(
            "Import relevé bancaire {year} : {applied_transactions} opérations ({total_amount:.2} €) appliquées sur {updated_cells} périodes"
        ),
    );

    let _ = app.emit(
        "transactions://apply-progress",
        serde_json::json!({ "done": total_cells, "total": total_cells, "percent": 100, "phase": "Terminé et synchronisé" }),
    );

    Ok(ApplyTransactionsResult {
        applied_transactions,
        updated_cells,
        total_amount,
    })
}
