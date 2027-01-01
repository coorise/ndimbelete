//! Bank statement parser, multi-level member matcher, and agnostic AI decision adapter
//! (`typesafe` | `openai` | `gemini`).

use calamine::{open_workbook_auto, Data, Reader};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use crate::models::{ContributionPeriod, Member};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankTransactionRow {
    pub row_index: usize,
    pub date_operation: String,
    pub month: i32,
    pub year: Option<i32>,
    pub libelle_court: String,
    pub type_operation: String,
    pub libelle_operation: String,
    pub valeur: String,
    pub montant: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankStatementPreview {
    pub file_name: String,
    pub sheets: Vec<String>,
    pub selected_sheet: String,
    pub header_row_index: usize,
    pub detected_year: Option<i32>,
    pub total_rows: usize,
    pub total_credit: f64,
    pub transactions: Vec<BankTransactionRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchedTransaction {
    pub row_index: usize,
    pub date_operation: String,
    pub month: i32,
    pub libelle_court: String,
    pub type_operation: String,
    pub libelle_operation: String,
    pub valeur: String,
    pub montant: f64,
    /// "found" | "to_check" | "not_found" | "ignored"
    pub bucket: String,
    pub status_label: String,
    pub method: String,
    pub confidence: f64,
    pub details: String,
    pub extracted_sender: String,
    pub member_id: Option<String>,
    pub card_number: Option<String>,
    pub member_name: Option<String>,
    pub target_period_id: Option<String>,
    pub target_period_month: Option<i32>,
    pub target_period_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankAnalysisSummary {
    pub year: i32,
    pub total: usize,
    pub found_count: usize,
    pub to_check_count: usize,
    pub not_found_count: usize,
    pub ignored_count: usize,
    pub ai_enabled: bool,
    pub ai_provider: String,
    pub items: Vec<MatchedTransaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiDecisionConfigInfo {
    pub configured: bool,
    pub healthy: Option<bool>,
    pub latency_ms: Option<u64>,
    pub message: String,
}

pub fn ai_config() -> (String, String, String, Option<String>) {
    let _ = dotenvy::dotenv();
    let provider = std::env::var("PROVIDER_DECISION_MODEL")
        .ok()
        .or_else(|| option_env!("PROVIDER_DECISION_MODEL").map(String::from))
        .unwrap_or_else(|| "typesafe".to_string())
        .trim()
        .to_lowercase();
    let model = std::env::var("DECISION_MODEL")
        .ok()
        .or_else(|| option_env!("DECISION_MODEL").map(String::from))
        .unwrap_or_default()
        .trim()
        .to_string();
    let base_url = std::env::var("PROVIDER_DECISION_BASE_URL")
        .ok()
        .or_else(|| option_env!("PROVIDER_DECISION_BASE_URL").map(String::from))
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_string();
    let key = std::env::var("PROVIDER_DECISION_MODEL_KEY")
        .ok()
        .or_else(|| std::env::var("TYPESAFE_API_KEY").ok())
        .or_else(|| option_env!("PROVIDER_DECISION_MODEL_KEY").map(String::from))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    (provider, model, base_url, key)
}

pub fn ai_config_info() -> AiDecisionConfigInfo {
    let (_, _, _, key) = ai_config();
    let configured = key.is_some();
    AiDecisionConfigInfo {
        configured,
        healthy: None,
        latency_ms: None,
        message: if configured {
            "Service IA configuré et prêt.".into()
        } else {
            "Service IA non configuré (mode règles locales actif).".into()
        },
    }
}

pub fn check_ai_health() -> AiDecisionConfigInfo {
    let (provider, model, base_url, key_opt) = ai_config();
    let Some(api_key) = key_opt else {
        return AiDecisionConfigInfo {
            configured: false,
            healthy: Some(false),
            latency_ms: None,
            message: "Service IA non configuré (mode règles locales uniquement).".into(),
        };
    };

    let started = std::time::Instant::now();
    let Ok(client) = Client::builder().timeout(Duration::from_secs(12)).build() else {
        return AiDecisionConfigInfo {
            configured: true,
            healthy: Some(false),
            latency_ms: None,
            message: "Client HTTP indisponible.".into(),
        };
    };

    let ok_res = if provider == "typesafe" {
        let url = if base_url.is_empty() {
            "https://api.typesafe.ai/v1/systemone".to_string()
        } else {
            format!("{base_url}/v1/systemone")
        };
        let m = if model.is_empty() { "jev-latest" } else { &model };
        let body = json!({
            "model": m,
            "state": "Health check ping",
            "questions": {
                "ok": {
                    "type": "choice",
                    "instructions": "Is this a health check ping?",
                    "criteria": { "yes": "Health check ping", "no": "Other" }
                }
            }
        });
        client.post(url).bearer_auth(&api_key).json(&body).send()
    } else if provider == "gemini" {
        let m = if model.is_empty() { "gemini-2.0-flash" } else { &model };
        let base = if base_url.is_empty() {
            "https://generativelanguage.googleapis.com".to_string()
        } else {
            base_url
        };
        let url = format!("{base}/v1beta/models/{m}?key={api_key}");
        client.get(url).send()
    } else {
        let base = if base_url.is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            base_url
        };
        let url = format!("{base}/models");
        client.get(url).bearer_auth(&api_key).send()
    };

    let ms = started.elapsed().as_millis() as u64;
    match ok_res {
        Ok(res) if res.status().is_success() => AiDecisionConfigInfo {
            configured: true,
            healthy: Some(true),
            latency_ms: Some(ms),
            message: format!("Service IA opérationnel ({ms} ms)."),
        },
        Ok(res) => AiDecisionConfigInfo {
            configured: true,
            healthy: Some(false),
            latency_ms: Some(ms),
            message: format!("Service IA inaccessible (HTTP {}).", res.status().as_u16()),
        },
        Err(_) => AiDecisionConfigInfo {
            configured: true,
            healthy: Some(false),
            latency_ms: Some(ms),
            message: "Impossible de joindre le service IA (réseau / délai dépassé).".into(),
        },
    }
}

/// Normalize text: strip accents, uppercase, keep ASCII alphanumeric + spaces.
pub fn normalize_for_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'À' | 'Á' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'A',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'E',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'Ò' | 'Ó' | 'Ô' | 'Ö' | 'Õ' => 'O',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
            'ç' | 'Ç' => 'C',
            'ñ' | 'Ñ' => 'N',
            'ý' | 'ÿ' | 'Ý' => 'Y',
            c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
            _ => ' ',
        };
        if mapped == ' ' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(mapped);
        }
    }
    out.trim().to_string()
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Float(f) => {
            if (f.fract()).abs() < 1e-9 {
                format!("{}", *f as i64)
            } else {
                format!("{:.2}", f)
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => {
            // Convert Excel serial date (days since 1899-12-30)
            let days = dt.as_f64().floor() as i64;
            if let Some(base) = chrono::NaiveDate::from_ymd_opt(1899, 12, 30) {
                if let Some(d) = base.checked_add_signed(chrono::Duration::days(days)) {
                    return d.format("%d/%m/%Y").to_string();
                }
            }
            dt.to_string()
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Error(_) => String::new(),
    }
}

fn parse_amount(cell: &Data) -> Option<f64> {
    match cell {
        Data::Float(f) => Some(*f),
        Data::Int(i) => Some(*i as f64),
        Data::String(s) => {
            let cleaned = s
                .replace('\u{00A0}', "")
                .replace(' ', "")
                .replace('€', "")
                .replace(',', ".");
            cleaned.trim().parse::<f64>().ok()
        }
        _ => None,
    }
}

fn parse_date_month_year(raw: &str) -> (String, i32, Option<i32>) {
    let t = raw.trim();
    if t.is_empty() {
        return (String::new(), 1, None);
    }
    // DD/MM/YYYY or DD/MM/YY or DD-MM-YYYY
    let parts: Vec<&str> = t.split(|c| c == '/' || c == '-').collect();
    if parts.len() == 3 {
        if let (Ok(a), Ok(b), Ok(c)) = (
            parts[0].trim().parse::<i32>(),
            parts[1].trim().parse::<i32>(),
            parts[2].trim().chars().take(4).collect::<String>().parse::<i32>(),
        ) {
            // YYYY-MM-DD
            if a >= 1900 && (1..=12).contains(&b) {
                return (format!("{:02}/{:02}/{:04}", c, b, a), b, Some(a));
            }
            // DD/MM/YY or DD/MM/YYYY
            if (1..=31).contains(&a) && (1..=12).contains(&b) {
                let y = if c < 100 { 2000 + c } else { c };
                return (format!("{:02}/{:02}/{:04}", a, b, y), b, Some(y));
            }
        }
    }
    // JS Date string e.g. "Fri Jan 02 2026 ..."
    let upper = t.to_uppercase();
    let month_map = [
        ("JAN", 1), ("FEB", 2), ("FEV", 2), ("MAR", 3), ("APR", 4), ("AVR", 4),
        ("MAY", 5), ("MAI", 5), ("JUN", 6), ("JUI", 6), ("JUL", 7), ("AUG", 8),
        ("AOU", 8), ("SEP", 9), ("OCT", 10), ("NOV", 11), ("DEC", 12),
    ];
    let mut found_m = 1;
    for (tok, m) in month_map {
        if upper.contains(tok) {
            found_m = m;
            break;
        }
    }
    let found_y = upper
        .split_whitespace()
        .find_map(|w| w.parse::<i32>().ok().filter(|y| (2000..=2100).contains(y)));
    (t.to_string(), found_m, found_y)
}

/// Parse an Excel (`.xls`, `.xlsx`, `.xlsm`, `.ods`) bank statement, automatically
/// locating the real header row (`Date operation`, `Libelle court`, `Type operation`,
/// `Libelle operation`, `Valeur`, `Montant`) and skipping leading summary/blank rows.
pub fn preview_bank_statement(
    path: &str,
    sheet_opt: Option<&str>,
) -> Result<BankStatementPreview, String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(format!("Fichier introuvable : {path}"));
    }
    let file_name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());

    let mut wb = open_workbook_auto(p)
        .map_err(|e| format!("Impossible d'ouvrir le fichier Excel : {e}"))?;
    let sheets = wb.sheet_names().to_vec();
    if sheets.is_empty() {
        return Err("Le classeur ne contient aucune feuille.".into());
    }

    let selected_sheet = sheet_opt
        .and_then(|s| sheets.iter().find(|n| n.as_str() == s).cloned())
        .unwrap_or_else(|| sheets[0].clone());

    let range = wb
        .worksheet_range(&selected_sheet)
        .map_err(|e| format!("Impossible de lire la feuille « {selected_sheet} » : {e}"))?;

    let all_rows: Vec<Vec<Data>> = range.rows().map(|r| r.to_vec()).collect();
    if all_rows.is_empty() {
        return Err("La feuille sélectionnée est vide.".into());
    }

    // Locate the true header row within the first 20 rows
    let mut header_row_index = 0usize;
    let mut col_date: Option<usize> = None;
    let mut col_lib_court: Option<usize> = None;
    let mut col_type: Option<usize> = None;
    let mut col_lib_op: Option<usize> = None;
    let mut col_valeur: Option<usize> = None;
    let mut col_montant: Option<usize> = None;

    for (r_idx, row) in all_rows.iter().take(20).enumerate() {
        let mut d = None;
        let mut lc = None;
        let mut tp = None;
        let mut lo = None;
        let mut vl = None;
        let mut mt = None;

        for (c_idx, cell) in row.iter().enumerate() {
            let norm = normalize_for_match(&cell_to_string(cell));
            if norm.is_empty() {
                continue;
            }
            if norm.contains("DATE") && (norm.contains("OPER") || d.is_none()) {
                d = Some(c_idx);
            } else if norm.contains("LIBELLE") && norm.contains("COURT") {
                lc = Some(c_idx);
            } else if norm.contains("TYPE") && norm.contains("OPER") {
                tp = Some(c_idx);
            } else if norm.contains("LIBELLE") && (norm.contains("OPER") || lo.is_none()) {
                lo = Some(c_idx);
            } else if norm.contains("VALEUR") {
                vl = Some(c_idx);
            } else if norm.contains("MONTANT") || norm.contains("DEBIT") || norm.contains("CREDIT") {
                mt = Some(c_idx);
            }
        }

        let score = [d, lc, tp, lo, vl, mt].iter().filter(|x| x.is_some()).count();
        if score >= 3 && lo.is_some() && mt.is_some() {
            header_row_index = r_idx;
            col_date = d;
            col_lib_court = lc;
            col_type = tp;
            col_lib_op = lo;
            col_valeur = vl;
            col_montant = mt;
            break;
        }
    }

    // Fallback to standard 6-column bank layout if header names are slightly unusual
    let c_date = col_date.unwrap_or(0);
    let c_lc = col_lib_court.unwrap_or(1);
    let c_type = col_type.unwrap_or(2);
    let c_lo = col_lib_op.unwrap_or(3);
    let c_val = col_valeur.unwrap_or(4);
    let c_mt = col_montant.unwrap_or(5);

    let mut transactions = Vec::new();
    let mut year_counts: HashMap<i32, usize> = HashMap::new();
    let mut total_credit = 0.0_f64;

    for (offset, row) in all_rows.iter().skip(header_row_index + 1).enumerate() {
        let get_str = |idx: usize| row.get(idx).map(cell_to_string).unwrap_or_default();
        let raw_date = get_str(c_date);
        let lib_court = get_str(c_lc);
        let type_op = get_str(c_type);
        let lib_op = get_str(c_lo);
        let valeur = get_str(c_val);
        let montant = row.get(c_mt).and_then(parse_amount).unwrap_or(0.0);

        if raw_date.is_empty() && lib_op.is_empty() && montant.abs() < 1e-6 {
            continue;
        }
        let (date_fmt, month, yr) = parse_date_month_year(&raw_date);
        if let Some(y) = yr {
            *year_counts.entry(y).or_insert(0) += 1;
        }
        if montant > 0.0 {
            total_credit += montant;
        }
        transactions.push(BankTransactionRow {
            row_index: header_row_index + 2 + offset,
            date_operation: date_fmt,
            month,
            year: yr,
            libelle_court: lib_court,
            type_operation: type_op,
            libelle_operation: lib_op,
            valeur,
            montant,
        });
    }

    let detected_year = year_counts
        .into_iter()
        .max_by_key(|(_, cnt)| *cnt)
        .map(|(y, _)| y);

    Ok(BankStatementPreview {
        file_name,
        sheets,
        selected_sheet,
        header_row_index,
        detected_year,
        total_rows: transactions.len(),
        total_credit,
        transactions,
    })
}

/// Damerau-Levenshtein distance (adjacent transposition = cost 1).
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let al = ac.len();
    let bl = bc.len();
    if al.abs_diff(bl) > 3 {
        return 99;
    }
    let mut d = vec![vec![0usize; bl + 1]; al + 1];
    for i in 0..=al {
        d[i][0] = i;
    }
    for j in 0..=bl {
        d[0][j] = j;
    }
    for i in 1..=al {
        for j in 1..=bl {
            let cost = if ac[i - 1] == bc[j - 1] { 0 } else { 1 };
            let mut v = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && ac[i - 1] == bc[j - 2] && ac[i - 2] == bc[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[al][bl]
}

fn tokens_similar(t1: &str, t2: &str) -> bool {
    if t1 == t2 {
        return true;
    }
    if t1.len() >= 4 && t2.len() >= 4 {
        if t1.starts_with(t2) || t2.starts_with(t1) {
            return true;
        }
        let dist = damerau_levenshtein(t1, t2);
        if dist <= 1 {
            return true;
        }
        if dist <= 2 && t1.len().min(t2.len()) >= 5 {
            return true;
        }
    }
    false
}

const NOISE_TOKENS: &[&str] = &[
    "M", "MR", "MME", "MLE", "MLLE", "MONSIEUR", "MADAME", "MADEMOISELLE", "OU",
    "COTISATION", "COTISATIONS", "DIMBELENTE", "NDIMBELENTE", "ENTRE", "AIDE",
    "VIR", "SEPA", "INST", "RECU", "VIREMENT", "ENVOYE", "DEPUIS", "REVOLUT",
    "FAIT", "GREEN", "GOT", "NOTPROVIDED", "FACTURE", "BANQUE", "REF", "REFERENCE",
    "BENEFICIAIRE", "ADHERENT", "ADH", "MOTIF", "ORIG", "FRM", "RNF", "EID", "REFBEN",
    "DE", "LA", "PART", "POUR", "DU", "DES", "LE", "LES", "ET", "A", "AU",
];

fn clean_person_tokens(raw: &str) -> Vec<String> {
    let norm = normalize_for_match(raw);
    norm.split_whitespace()
        .filter(|t| t.len() >= 2)
        .filter(|t| !NOISE_TOKENS.contains(t))
        .filter(|t| !is_card_pattern(t))
        .map(String::from)
        .collect()
}

fn is_card_pattern(tok: &str) -> bool {
    let b = tok.as_bytes();
    if b.len() == 4
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3].is_ascii_alphabetic()
    {
        return true;
    }
    if (b.len() == 3 || b.len() == 4)
        && b[0].is_ascii_alphabetic()
        && b[1].is_ascii_alphabetic()
        && b[2..].iter().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

struct ExtractedSegments {
    frm: Option<String>,
    orig: Option<String>,
    rnf: Option<String>,
    motif: Option<String>,
    candidate_cards: Vec<String>,
    candidate_names: Vec<String>,
    display_sender: String,
}

fn extract_segments(lib_op: &str) -> ExtractedSegments {
    let mut tags: HashMap<String, String> = HashMap::new();
    let mut positions: Vec<(usize, usize, String)> = Vec::new();
    let bytes = lib_op.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                end += 1;
            }
            if end > start && (end == bytes.len() || bytes[end].is_ascii_whitespace()) {
                let tag = lib_op[start..end].to_ascii_uppercase();
                if matches!(tag.as_str(), "FRM" | "ORIG" | "RNF" | "MOTIF" | "EID" | "REFBEN") {
                    positions.push((i, end, tag));
                }
            }
        }
        i += 1;
    }

    for idx in 0..positions.len() {
        let (_, val_start, ref tag) = positions[idx];
        let val_end = if idx + 1 < positions.len() {
            positions[idx + 1].0
        } else {
            lib_op.len()
        };
        let val = lib_op[val_start..val_end].trim().to_string();
        if !val.is_empty() && !val.eq_ignore_ascii_case("NOTPROVIDED") {
            tags.entry(tag.clone()).or_insert(val);
        }
    }

    // Extract card candidates (999A, AA99, AA 99)
    let mut candidate_cards = Vec::new();
    let norm = normalize_for_match(lib_op);
    let words: Vec<&str> = norm.split_whitespace().collect();
    for idx in 0..words.len() {
        let w = words[idx];
        if is_card_pattern(w) && !candidate_cards.iter().any(|c| c == w) {
            candidate_cards.push(w.to_string());
        }
        if idx + 1 < words.len() && w.len() == 2 && w.chars().all(|c| c.is_ascii_alphabetic()) {
            let next = words[idx + 1];
            if (next.len() == 1 || next.len() == 2) && next.chars().all(|c| c.is_ascii_digit()) {
                let combined = format!("{w}{next}");
                if !candidate_cards.iter().any(|c| c == &combined) {
                    candidate_cards.push(combined);
                }
            }
        }
    }

    let mut candidate_names = Vec::new();
    for key in ["RNF", "MOTIF", "FRM", "ORIG", "EID"] {
        if let Some(seg) = tags.get(key) {
            let toks = clean_person_tokens(seg);
            if !toks.is_empty() {
                let joined = toks.join(" ");
                if !candidate_names.contains(&joined) {
                    candidate_names.push(joined);
                }
            }
        }
    }
    if candidate_names.is_empty() {
        let toks = clean_person_tokens(lib_op);
        if !toks.is_empty() {
            candidate_names.push(toks.join(" "));
        }
    }

    let display_sender = tags
        .get("FRM")
        .or_else(|| tags.get("ORIG"))
        .or_else(|| tags.get("RNF"))
        .cloned()
        .unwrap_or_else(|| lib_op.chars().take(48).collect());

    ExtractedSegments {
        frm: tags.remove("FRM"),
        orig: tags.remove("ORIG"),
        rnf: tags.remove("RNF"),
        motif: tags.remove("MOTIF"),
        candidate_cards,
        candidate_names,
        display_sender,
    }
}

fn detect_bank_fee(tx: &BankTransactionRow) -> Option<&'static str> {
    let text = normalize_for_match(&format!(
        "{} {} {}",
        tx.libelle_court, tx.type_operation, tx.libelle_operation
    ));
    if text.contains("COMMISSION") {
        return Some("Commissions bancaires");
    }
    if text.contains("FRAIS") || text.contains("AGIOS") || text.contains("COTIS COMM") {
        return Some("Frais bancaires");
    }
    if text.contains("CHEQUE") {
        return Some("Chèque");
    }
    if text.contains("PRELEVEMENT") || text.contains("PRLV") {
        return Some("Prélèvement");
    }
    if tx.montant <= 0.0 {
        return Some("Opération au débit (dépense/frais)");
    }
    None
}

/// Map a transaction calendar month (1..=12) to the previous/current session period.
/// Example: if sessions are [1, 3, 5, 7, 9, 11], February (2) belongs to January (1).
pub fn map_month_to_period<'a>(
    month: i32,
    periods: &'a [ContributionPeriod],
) -> Option<&'a ContributionPeriod> {
    if periods.is_empty() {
        return None;
    }
    periods
        .iter()
        .rev()
        .find(|p| p.period_month <= month)
        .or_else(|| periods.first())
}

struct IndexedMember<'a> {
    member: &'a Member,
    card_clean: String,
    full_norm: String,
    nom_tokens: Vec<String>,
    prenom_tokens: Vec<String>,
}

fn score_candidate(cand_tokens: &[String], m: &IndexedMember<'_>) -> (f64, bool, bool) {
    if cand_tokens.is_empty() {
        return (0.0, false, false);
    }
    let mut nom_hits = 0usize;
    for nt in &m.nom_tokens {
        if cand_tokens.iter().any(|ct| tokens_similar(ct, nt)) {
            nom_hits += 1;
        }
    }
    let mut prenom_hits = 0usize;
    for pt in &m.prenom_tokens {
        if cand_tokens.iter().any(|ct| tokens_similar(ct, pt)) {
            prenom_hits += 1;
        }
    }

    let nom_ratio = if m.nom_tokens.is_empty() {
        0.0
    } else {
        nom_hits as f64 / m.nom_tokens.len() as f64
    };
    let prenom_ratio = if m.prenom_tokens.is_empty() {
        0.0
    } else {
        prenom_hits as f64 / m.prenom_tokens.len() as f64
    };

    if nom_hits > 0 && prenom_hits > 0 {
        let base = 0.50 * nom_ratio + 0.50 * prenom_ratio;
        let bonus = if nom_ratio >= 0.99 && prenom_ratio >= 0.99 { 0.05 } else { 0.0 };
        ((base + bonus).min(1.0), false, false)
    } else if nom_hits > 0 && nom_ratio >= 0.99 && m.nom_tokens.iter().any(|t| t.len() >= 4) {
        (0.68, true, false) // surname only -> to_check
    } else if prenom_hits >= 2 {
        (0.66, false, true) // compound first name only -> to_check
    } else {
        (0.0, false, false)
    }
}

/// Agnostic AI Decision Adapter (`typesafe` | `openai` | `gemini`) for ambiguous matches.
fn ai_disambiguate(
    tx: &BankTransactionRow,
    extracted_name: &str,
    candidates: &[(&Member, f64)],
) -> Option<(String, f64, String)> {
    let (provider, model, base_url, key_opt) = ai_config();
    let api_key = key_opt?;
    if candidates.is_empty() {
        return None;
    }

    let client = Client::builder().timeout(Duration::from_secs(20)).build().ok()?;
    let options_desc: Vec<String> = candidates
        .iter()
        .take(5)
        .map(|(m, _)| {
            format!(
                "- {}: {} {} (Ville: {}, Paiement: {})",
                m.card_number,
                m.last_name,
                m.first_name,
                m.city.as_deref().unwrap_or("N/A"),
                m.payment_method
            )
        })
        .collect();

    let prompt = format!(
        "Virement bancaire de cotisation associative.\nOpération: \"{}\"\nNom extrait: \"{}\"\nMontant: {:.2} €\nCandidats:\n{}\n- none: Aucun candidat ne correspond avec certitude.\nRéponds STRICTEMENT en JSON: {{\"choice\":\"<card_number ou none>\",\"confidence\":0.0-1.0,\"rationale\":\"courte explication\"}}",
        tx.libelle_operation,
        extracted_name,
        tx.montant,
        options_desc.join("\n")
    );

    if provider == "typesafe" {
        let url = if base_url.is_empty() {
            "https://api.typesafe.ai/v1/systemone".to_string()
        } else {
            format!("{base_url}/v1/systemone")
        };
        let m = if model.is_empty() { "jev-latest" } else { &model };
        let mut criteria = serde_json::Map::new();
        for (m_cand, _) in candidates.iter().take(5) {
            criteria.insert(
                m_cand.card_number.clone(),
                json!(format!("Adhérent: {} {} (N° {})", m_cand.last_name, m_cand.first_name, m_cand.card_number)),
            );
        }
        criteria.insert("none".into(), json!("Aucun de ces adhérents ne correspond."));
        let body = json!({
            "model": m,
            "state": prompt,
            "questions": {
                "decision": {
                    "type": "choice",
                    "instructions": "Quel adhérent correspond à ce virement bancaire ?",
                    "criteria": criteria
                }
            }
        });
        let res = client
            .post(url)
            .bearer_auth(&api_key)
            .json(&body)
            .send()
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        let val: Value = res.json().ok()?;
        let choice = val["answers"]["decision"]["choice"].as_str()?.to_string();
        let conf = val["answers"]["decision"]["confidence"].as_f64().unwrap_or(0.8);
        if choice == "none" {
            return None;
        }
        return Some((choice, conf, format!("Décision IA ({:.0}%)", conf * 100.0)));
    }

    if provider == "gemini" {
        let m = if model.is_empty() { "gemini-2.0-flash" } else { &model };
        let base = if base_url.is_empty() {
            "https://generativelanguage.googleapis.com".to_string()
        } else {
            base_url
        };
        let url = format!("{base}/v1beta/models/{m}:generateContent?key={api_key}");
        let body = json!({
            "contents": [{ "parts": [{ "text": prompt }] }],
            "generationConfig": { "responseMimeType": "application/json", "temperature": 0.0 }
        });
        let res = client.post(url).json(&body).send().ok()?;
        if !res.status().is_success() {
            return None;
        }
        let val: Value = res.json().ok()?;
        let text = val["candidates"][0]["content"]["parts"][0]["text"].as_str()?;
        let parsed: Value = serde_json::from_str(text).ok()?;
        let choice = parsed["choice"].as_str()?.to_string();
        let conf = parsed["confidence"].as_f64().unwrap_or(0.8);
        let rationale = parsed["rationale"].as_str().unwrap_or("Décision IA Gemini");
        if choice == "none" {
            return None;
        }
        return Some((choice, conf, format!("{rationale} (Gemini)")));
    }

    // Default OpenAI-compatible adapter
    let m = if model.is_empty() { "gpt-4o-mini" } else { &model };
    let base = if base_url.is_empty() {
        "https://api.openai.com/v1".to_string()
    } else {
        base_url
    };
    let url = format!("{base}/chat/completions");
    let body = json!({
        "model": m,
        "temperature": 0.0,
        "response_format": { "type": "json_object" },
        "messages": [
            { "role": "system", "content": "Tu es un assistant comptable qui identifie l'adhérent correspondant à un virement bancaire. Réponds uniquement en JSON." },
            { "role": "user", "content": prompt }
        ]
    });
    let res = client
        .post(url)
        .bearer_auth(&api_key)
        .json(&body)
        .send()
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let val: Value = res.json().ok()?;
    let text = val["choices"][0]["message"]["content"].as_str()?;
    let parsed: Value = serde_json::from_str(text).ok()?;
    let choice = parsed["choice"].as_str()?.to_string();
    let conf = parsed["confidence"].as_f64().unwrap_or(0.8);
    let rationale = parsed["rationale"].as_str().unwrap_or("Décision IA OpenAI");
    if choice == "none" {
        return None;
    }
    Some((choice, conf, format!("{rationale} (OpenAI)")))
}

pub fn analyze_transactions<F>(
    year: i32,
    transactions: &[BankTransactionRow],
    members: &[Member],
    periods: &[ContributionPeriod],
    use_ai: bool,
    mut on_progress: F,
) -> BankAnalysisSummary
where
    F: FnMut(usize, usize),
{
    let (ai_provider, _, _, ai_key) = ai_config();
    let ai_enabled = use_ai && ai_key.is_some();

    let indexed: Vec<IndexedMember<'_>> = members
        .iter()
        .map(|m| {
            let card_clean = m.card_number.to_uppercase().replace(' ', "");
            let full_norm = normalize_for_match(&format!("{} {}", m.last_name, m.first_name));
            let nom_tokens: Vec<String> = normalize_for_match(&m.last_name)
                .split_whitespace()
                .filter(|t| t.len() >= 2)
                .map(String::from)
                .collect();
            let prenom_tokens: Vec<String> = normalize_for_match(&m.first_name)
                .split_whitespace()
                .filter(|t| t.len() >= 2)
                .map(String::from)
                .collect();
            IndexedMember {
                member: m,
                card_clean,
                full_norm,
                nom_tokens,
                prenom_tokens,
            }
        })
        .collect();

    let by_card: HashMap<String, usize> = indexed
        .iter()
        .enumerate()
        .map(|(i, im)| (im.card_clean.clone(), i))
        .collect();

    let total = transactions.len();
    let mut results: Vec<MatchedTransaction> = Vec::with_capacity(total);
    let mut sender_memory: HashMap<String, usize> = HashMap::new();
    let mut sender_keys: Vec<Option<String>> = Vec::with_capacity(total);

    // Pass 1: Fees -> Card -> Name -> AI disambiguation
    for (idx, tx) in transactions.iter().enumerate() {
        let target_period = map_month_to_period(tx.month, periods);
        let tp_id = target_period.map(|p| p.id.clone());
        let tp_month = target_period.map(|p| p.period_month);
        let tp_label = target_period.map(|p| p.label.clone());

        if let Some(reason) = detect_bank_fee(tx) {
            sender_keys.push(None);
            results.push(MatchedTransaction {
                row_index: tx.row_index,
                date_operation: tx.date_operation.clone(),
                month: tx.month,
                libelle_court: tx.libelle_court.clone(),
                type_operation: tx.type_operation.clone(),
                libelle_operation: tx.libelle_operation.clone(),
                valeur: tx.valeur.clone(),
                montant: tx.montant,
                bucket: "ignored".into(),
                status_label: "Non applicable".into(),
                method: "bank_fee".into(),
                confidence: 1.0,
                details: reason.into(),
                extracted_sender: tx.libelle_court.clone(),
                member_id: None,
                card_number: None,
                member_name: None,
                target_period_id: tp_id,
                target_period_month: tp_month,
                target_period_label: tp_label,
            });
            if idx % 25 == 0 || idx + 1 == total {
                on_progress(idx + 1, total);
            }
            continue;
        }

        let segs = extract_segments(&tx.libelle_operation);
        let sender_key = segs
            .frm
            .as_deref()
            .or(segs.orig.as_deref())
            .map(normalize_for_match)
            .filter(|s| s.len() >= 5);
        sender_keys.push(sender_key.clone());

        // 1. Direct card or 1-char typo card match
        let mut matched_card: Option<(usize, &'static str, String)> = None;
        let op_norm = normalize_for_match(&tx.libelle_operation);
        for cand in &segs.candidate_cards {
            if let Some(&mi) = by_card.get(cand) {
                matched_card = Some((
                    mi,
                    "direct_card",
                    format!("Code carte {} trouvé dans le libellé", indexed[mi].member.card_number),
                ));
                break;
            }
            for (code, &mi) in &by_card {
                if damerau_levenshtein(cand, code) <= 1 {
                    let has_tok = indexed[mi]
                        .nom_tokens
                        .iter()
                        .chain(indexed[mi].prenom_tokens.iter())
                        .any(|t| t.len() >= 3 && op_norm.contains(t.as_str()));
                    if has_tok {
                        matched_card = Some((
                            mi,
                            "card_typo",
                            format!(
                                "Code carte corrigé {} (trouvé: {}) avec confirmation nom",
                                indexed[mi].member.card_number, cand
                            ),
                        ));
                        break;
                    }
                }
            }
            if matched_card.is_some() {
                break;
            }
        }

        if let Some((mi, method, details)) = matched_card {
            let m = indexed[mi].member;
            if let Some(sk) = sender_key {
                sender_memory.entry(sk).or_insert(mi);
            }
            results.push(MatchedTransaction {
                row_index: tx.row_index,
                date_operation: tx.date_operation.clone(),
                month: tx.month,
                libelle_court: tx.libelle_court.clone(),
                type_operation: tx.type_operation.clone(),
                libelle_operation: tx.libelle_operation.clone(),
                valeur: tx.valeur.clone(),
                montant: tx.montant,
                bucket: "found".into(),
                status_label: "OK".into(),
                method: method.into(),
                confidence: 1.0,
                details,
                extracted_sender: segs.display_sender,
                member_id: Some(m.id.clone()),
                card_number: Some(m.card_number.clone()),
                member_name: Some(format!("{} {}", m.last_name, m.first_name)),
                target_period_id: tp_id,
                target_period_month: tp_month,
                target_period_label: tp_label,
            });
            if idx % 25 == 0 || idx + 1 == total {
                on_progress(idx + 1, total);
            }
            continue;
        }

        // 2. Multi-criteria Name Matching across candidate segments (RNF/MOTIF prioritized)
        let mut best_pool: Vec<(usize, f64, bool, bool, String)> = Vec::new();
        for cand_name in &segs.candidate_names {
            let cand_toks: Vec<String> = cand_name.split_whitespace().map(String::from).collect();
            if cand_toks.is_empty() {
                continue;
            }
            let mut local_matches: Vec<(usize, f64, bool, bool)> = Vec::new();
            for (mi, im) in indexed.iter().enumerate() {
                let (sc, nom_only, compound_only) = score_candidate(&cand_toks, im);
                if sc >= 0.65 {
                    local_matches.push((mi, sc, nom_only, compound_only));
                }
            }
            local_matches.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            if let Some(top) = local_matches.first() {
                let top_score = top.1;
                let prev_best = best_pool.first().map(|x| x.1).unwrap_or(0.0);
                if top_score > prev_best {
                    best_pool = local_matches
                        .into_iter()
                        .take(5)
                        .map(|(mi, sc, no, co)| (mi, sc, no, co, cand_name.clone()))
                        .collect();
                }
                if top_score >= 0.90 {
                    break;
                }
            }
        }

        let item = if let Some((top_mi, top_score, nom_only, compound_only, ext_name)) =
            best_pool.first().cloned()
        {
            if nom_only || compound_only {
                let m = indexed[top_mi].member;
                MatchedTransaction {
                    row_index: tx.row_index,
                    date_operation: tx.date_operation.clone(),
                    month: tx.month,
                    libelle_court: tx.libelle_court.clone(),
                    type_operation: tx.type_operation.clone(),
                    libelle_operation: tx.libelle_operation.clone(),
                    valeur: tx.valeur.clone(),
                    montant: tx.montant,
                    bucket: "to_check".into(),
                    status_label: if nom_only {
                        format!("À vérifier — Nom concordant ({})", m.last_name)
                    } else {
                        format!("À vérifier — Prénom concordant ({})", m.first_name)
                    },
                    method: "fuzzy_name".into(),
                    confidence: top_score,
                    details: format!("Correspondance partielle sur « {ext_name} »"),
                    extracted_sender: segs.display_sender,
                    member_id: Some(m.id.clone()),
                    card_number: Some(m.card_number.clone()),
                    member_name: Some(format!("{} {}", m.last_name, m.first_name)),
                    target_period_id: tp_id,
                    target_period_month: tp_month,
                    target_period_label: tp_label,
                }
            } else {
                let full_pool: Vec<(usize, f64)> = best_pool
                    .iter()
                    .filter(|x| !x.2 && !x.3 && (top_score - x.1).abs() < 0.12)
                    .map(|x| (x.0, x.1))
                    .collect();

                let mut chosen: Option<(usize, &'static str, f64, String)> = None;
                if full_pool.len() == 1 && top_score >= 0.75 {
                    chosen = Some((
                        top_mi,
                        "exact_name",
                        top_score,
                        format!("Correspondance nom/prénom sur « {ext_name} »"),
                    ));
                } else if full_pool.len() > 1 {
                    // Tie-breaker 1: active member
                    let actives: Vec<usize> = full_pool
                        .iter()
                        .filter(|(mi, _)| indexed[*mi].member.status == "active")
                        .map(|(mi, _)| *mi)
                        .collect();
                    if actives.len() == 1 {
                        chosen = Some((
                            actives[0],
                            "exact_name",
                            top_score,
                            "Résolu en faveur du membre actif".into(),
                        ));
                    }
                    // Tie-breaker 2: bank_transfer payment method
                    if chosen.is_none() {
                        let virement: Vec<usize> = full_pool
                            .iter()
                            .filter(|(mi, _)| indexed[*mi].member.payment_method == "bank_transfer")
                            .map(|(mi, _)| *mi)
                            .collect();
                        if virement.len() == 1 {
                            chosen = Some((
                                virement[0],
                                "exact_name",
                                top_score,
                                "Résolu par filtre Virement bancaire".into(),
                            ));
                        }
                    }
                    // Tie-breaker 3: Agnostic AI Decision Model
                    if chosen.is_none() && ai_enabled {
                        let ai_cands: Vec<(&Member, f64)> = full_pool
                            .iter()
                            .map(|(mi, sc)| (indexed[*mi].member, *sc))
                            .collect();
                        if let Some((card, conf, rationale)) = ai_disambiguate(tx, &ext_name, &ai_cands) {
                            let clean = card.to_uppercase().replace(' ', "");
                            if let Some(&mi) = by_card.get(&clean) {
                                chosen = Some((mi, "ai_decision", conf, rationale));
                            }
                        }
                    }
                }

                if let Some((mi, method, conf, details)) = chosen {
                    let m = indexed[mi].member;
                    if let Some(sk) = sender_key {
                        sender_memory.entry(sk).or_insert(mi);
                    }
                    MatchedTransaction {
                        row_index: tx.row_index,
                        date_operation: tx.date_operation.clone(),
                        month: tx.month,
                        libelle_court: tx.libelle_court.clone(),
                        type_operation: tx.type_operation.clone(),
                        libelle_operation: tx.libelle_operation.clone(),
                        valeur: tx.valeur.clone(),
                        montant: tx.montant,
                        bucket: "found".into(),
                        status_label: "OK".into(),
                        method: method.into(),
                        confidence: conf,
                        details,
                        extracted_sender: segs.display_sender,
                        member_id: Some(m.id.clone()),
                        card_number: Some(m.card_number.clone()),
                        member_name: Some(format!("{} {}", m.last_name, m.first_name)),
                        target_period_id: tp_id,
                        target_period_month: tp_month,
                        target_period_label: tp_label,
                    }
                } else {
                    let m = indexed[top_mi].member;
                    MatchedTransaction {
                        row_index: tx.row_index,
                        date_operation: tx.date_operation.clone(),
                        month: tx.month,
                        libelle_court: tx.libelle_court.clone(),
                        type_operation: tx.type_operation.clone(),
                        libelle_operation: tx.libelle_operation.clone(),
                        valeur: tx.valeur.clone(),
                        montant: tx.montant,
                        bucket: "to_check".into(),
                        status_label: "À vérifier — Ambiguïté".into(),
                        method: "fuzzy_name".into(),
                        confidence: top_score,
                        details: format!("Plusieurs candidats possibles pour « {ext_name} »"),
                        extracted_sender: segs.display_sender,
                        member_id: Some(m.id.clone()),
                        card_number: Some(m.card_number.clone()),
                        member_name: Some(format!("{} {}", m.last_name, m.first_name)),
                        target_period_id: tp_id,
                        target_period_month: tp_month,
                        target_period_label: tp_label,
                    }
                }
            }
        } else {
            MatchedTransaction {
                row_index: tx.row_index,
                date_operation: tx.date_operation.clone(),
                month: tx.month,
                libelle_court: tx.libelle_court.clone(),
                type_operation: tx.type_operation.clone(),
                libelle_operation: tx.libelle_operation.clone(),
                valeur: tx.valeur.clone(),
                montant: tx.montant,
                bucket: "not_found".into(),
                status_label: "Non identifié".into(),
                method: "none".into(),
                confidence: 0.0,
                details: if !segs.candidate_cards.is_empty() {
                    format!("Code(s) absent(s) de la liste : {}", segs.candidate_cards.join(", "))
                } else {
                    "Aucun adhérent correspondant trouvé".into()
                },
                extracted_sender: segs.display_sender,
                member_id: None,
                card_number: None,
                member_name: None,
                target_period_id: tp_id,
                target_period_month: tp_month,
                target_period_label: tp_label,
            }
        };

        results.push(item);
        if idx % 25 == 0 || idx + 1 == total {
            on_progress(idx + 1, total);
        }
    }

    // Pass 2: Habitual sender memory (resolve remaining not_found / to_check from known senders)
    let mut seen_senders: HashSet<String> = HashSet::new();
    for (idx, item) in results.iter_mut().enumerate() {
        if item.bucket == "not_found" || item.bucket == "to_check" {
            if let Some(Some(sk)) = sender_keys.get(idx) {
                if let Some(&mi) = sender_memory.get(sk) {
                    let m = indexed[mi].member;
                    item.bucket = "found".into();
                    item.status_label = "OK (Émetteur habituel)".into();
                    item.method = "sender_memory".into();
                    item.confidence = 0.92;
                    item.details = format!("Reconnu via émetteur habituel ({})", m.card_number);
                    item.member_id = Some(m.id.clone());
                    item.card_number = Some(m.card_number.clone());
                    item.member_name = Some(format!("{} {}", m.last_name, m.first_name));
                    seen_senders.insert(sk.clone());
                }
            }
        }
    }
    let _ = seen_senders;

    let found_count = results.iter().filter(|r| r.bucket == "found").count();
    let to_check_count = results.iter().filter(|r| r.bucket == "to_check").count();
    let not_found_count = results.iter().filter(|r| r.bucket == "not_found").count();
    let ignored_count = results.iter().filter(|r| r.bucket == "ignored").count();

    BankAnalysisSummary {
        year,
        total,
        found_count,
        to_check_count,
        not_found_count,
        ignored_count,
        ai_enabled,
        ai_provider,
        items: results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_month_mapping() {
        let periods: Vec<ContributionPeriod> = [1, 3, 5, 7, 9, 11]
            .into_iter()
            .map(|m| ContributionPeriod {
                id: format!("p{m}"),
                year_id: "y2026".into(),
                period_month: m,
                label: format!("M{m}"),
                meeting_date: None,
                collect_start: None,
                collect_end: None,
                sort_order: Some(m),
                label_color: None,
            })
            .collect();

        assert_eq!(map_month_to_period(1, &periods).unwrap().period_month, 1);
        assert_eq!(map_month_to_period(2, &periods).unwrap().period_month, 1); // Feb -> Jan
        assert_eq!(map_month_to_period(4, &periods).unwrap().period_month, 3); // Apr -> Mar
        assert_eq!(map_month_to_period(12, &periods).unwrap().period_month, 11); // Dec -> Nov
    }

    #[test]
    fn test_preview_operations_2026_xls() {
        let path = "../.project/draft/references/ndimbelente_data/data/sources/OPERATIONS 2026.xls";
        if !std::path::Path::new(path).exists() {
            return;
        }
        let preview = preview_bank_statement(path, None).expect("parse OPERATIONS 2026.xls");
        assert_eq!(preview.header_row_index, 2, "Should skip 2 leading summary/blank rows");
        assert!(preview.total_rows > 100, "Should parse bank operations");
        assert_eq!(preview.detected_year, Some(2026));
        println!(
            "OPERATIONS 2026.xls parsed cleanly: sheet={}, header_row={}, rows={}, total_credit={:.2} EUR",
            preview.selected_sheet,
            preview.header_row_index + 1,
            preview.total_rows,
            preview.total_credit
        );
    }
}
