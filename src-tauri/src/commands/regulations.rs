//! Regulations / Terms of Use CRUD + PDF export commands.

use printpdf::{BuiltinFont, Mm, PdfDocument};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use tauri::State;
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Regulation {
    pub id: String,
    pub title: String,
    pub category: String,
    pub content_html: String,
    pub version: String,
    pub is_published: bool,
    pub updated_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveRegulationInput {
    pub title: String,
    #[serde(default)]
    pub category: Option<String>,
    pub content_html: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub is_published: bool,
}

fn default_true() -> bool {
    true
}

fn ensure_regulations_table(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS regulations (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            category TEXT NOT NULL DEFAULT 'Règlement intérieur',
            content_html TEXT NOT NULL DEFAULT '',
            version TEXT NOT NULL DEFAULT '1.0',
            is_published INTEGER NOT NULL DEFAULT 1,
            updated_by TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )
    .map_err(|e| e.to_string())
}

fn map_regulation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Regulation> {
    Ok(Regulation {
        id: r.get(0)?,
        title: r.get(1)?,
        category: r.get(2)?,
        content_html: r.get(3)?,
        version: r.get(4)?,
        is_published: r.get::<_, i64>(5)? != 0,
        updated_by: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn current_author_name(conn: &rusqlite::Connection, state: &AppState) -> Option<String> {
    let sid = state.session_staff_id.lock().clone()?;
    conn.query_row("SELECT full_name FROM staff WHERE id = ?1", [&sid], |r| r.get(0))
        .ok()
}

#[tauri::command]
pub fn list_regulations(state: State<'_, AppState>) -> Result<Vec<Regulation>, String> {
    let conn = state.db.lock();
    ensure_regulations_table(&conn)?;
    let is_member = state.current_member_id().is_some();
    let sql = if is_member {
        "SELECT id, title, category, content_html, version, is_published, updated_by, created_at, updated_at
         FROM regulations
         WHERE is_published = 1
         ORDER BY updated_at DESC"
    } else {
        "SELECT id, title, category, content_html, version, is_published, updated_by, created_at, updated_at
         FROM regulations
         ORDER BY updated_at DESC"
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], map_regulation)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

#[tauri::command]
pub fn create_regulation(
    state: State<'_, AppState>,
    input: SaveRegulationInput,
) -> Result<Regulation, String> {
    if state.current_member_id().is_some() {
        return Err("Action réservée au personnel autorisé.".into());
    }
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err("Le titre du règlement est obligatoire.".into());
    }
    let category = input
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Règlement intérieur")
        .to_string();
    let version = input
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("1.0")
        .to_string();

    let conn = state.db.lock();
    ensure_regulations_table(&conn)?;
    let id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let author = current_author_name(&conn, &state);

    conn.execute(
        "INSERT INTO regulations (id, title, category, content_html, version, is_published, updated_by, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            id,
            title,
            category,
            input.content_html,
            version,
            if input.is_published { 1 } else { 0 },
            author,
            now,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    crate::commands::note(&state, &conn, "regulations", "create", format!("Règlement créé : {title}"));

    // Best-effort background auto-push to Firestore when connected
    let snap = crate::services::collab::make_snapshot_bytes(&conn).ok();
    let msg = format!("Règlement créé : {title}");
    let staff_id = state.session_staff_id.lock().clone();
    let author_bg = author.clone();
    if let Some(bytes) = snap {
        std::thread::spawn(move || {
            let _ = crate::services::collab::auto_push_snapshot_bytes(
                bytes,
                msg,
                author_bg,
                staff_id,
            );
        });
    }

    Ok(Regulation {
        id,
        title,
        category,
        content_html: input.content_html,
        version,
        is_published: input.is_published,
        updated_by: author,
        created_at: now.clone(),
        updated_at: now,
    })
}

#[tauri::command]
pub fn update_regulation(
    state: State<'_, AppState>,
    id: String,
    input: SaveRegulationInput,
) -> Result<Regulation, String> {
    if state.current_member_id().is_some() {
        return Err("Action réservée au personnel autorisé.".into());
    }
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err("Le titre du règlement est obligatoire.".into());
    }
    let category = input
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Règlement intérieur")
        .to_string();
    let version = input
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("1.0")
        .to_string();

    let conn = state.db.lock();
    ensure_regulations_table(&conn)?;
    let now = chrono::Utc::now().to_rfc3339();
    let author = current_author_name(&conn, &state);

    let updated = conn
        .execute(
            "UPDATE regulations
             SET title = ?1, category = ?2, content_html = ?3, version = ?4, is_published = ?5, updated_by = ?6, updated_at = ?7
             WHERE id = ?8",
            params![
                title,
                category,
                input.content_html,
                version,
                if input.is_published { 1 } else { 0 },
                author,
                now,
                id
            ],
        )
        .map_err(|e| e.to_string())?;
    if updated == 0 {
        return Err("Règlement introuvable.".into());
    }

    crate::commands::note(&state, &conn, "regulations", "update", format!("Règlement mis à jour : {title}"));

    let snap = crate::services::collab::make_snapshot_bytes(&conn).ok();
    let msg = format!("Règlement mis à jour : {title}");
    let staff_id = state.session_staff_id.lock().clone();
    let author_bg = author.clone();
    if let Some(bytes) = snap {
        std::thread::spawn(move || {
            let _ = crate::services::collab::auto_push_snapshot_bytes(
                bytes,
                msg,
                author_bg,
                staff_id,
            );
        });
    }

    conn.query_row(
        "SELECT id, title, category, content_html, version, is_published, updated_by, created_at, updated_at
         FROM regulations WHERE id = ?1",
        [&id],
        map_regulation,
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_regulation(state: State<'_, AppState>, id: String) -> Result<(), String> {
    if state.current_member_id().is_some() {
        return Err("Action réservée au personnel autorisé.".into());
    }
    let conn = state.db.lock();
    ensure_regulations_table(&conn)?;
    conn.execute("DELETE FROM regulations WHERE id = ?1", [&id])
        .map_err(|e| e.to_string())?;
    crate::commands::note(&state, &conn, "regulations", "delete", format!("Règlement supprimé ({id})"));

    let snap = crate::services::collab::make_snapshot_bytes(&conn).ok();
    let staff_id = state.session_staff_id.lock().clone();
    let author_bg = current_author_name(&conn, &state);
    if let Some(bytes) = snap {
        std::thread::spawn(move || {
            let _ = crate::services::collab::auto_push_snapshot_bytes(
                bytes,
                "Règlement supprimé".to_string(),
                author_bg,
                staff_id,
            );
        });
    }
    Ok(())
}

/// Convert HTML into structured plain-text blocks (`(is_heading, is_bold, text)`) for clean A4 PDF output.
fn html_to_blocks(html: &str) -> Vec<(u8, String)> {
    let normalized = html
        .replace("\r\n", "\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("</p>", "\n")
        .replace("</div>", "\n")
        .replace("</h1>", "\n")
        .replace("</h2>", "\n")
        .replace("</h3>", "\n")
        .replace("</li>", "\n")
        .replace("<hr>", "\n------------------------------------------------------------\n")
        .replace("<hr/>", "\n------------------------------------------------------------\n")
        .replace("<hr />", "\n------------------------------------------------------------\n");

    let mut out = Vec::new();
    for raw_line in normalized.split('\n') {
        let lower = raw_line.to_lowercase();
        let level = if lower.contains("<h1") {
            1
        } else if lower.contains("<h2") {
            2
        } else if lower.contains("<h3") {
            3
        } else if lower.contains("<li") {
            4
        } else {
            0
        };

        // Strip HTML tags
        let mut text = String::new();
        let mut in_tag = false;
        for ch in raw_line.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => in_tag = false,
                _ if !in_tag => text.push(ch),
                _ => {}
            }
        }
        let decoded = text
            .replace("&nbsp;", " ")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .trim()
            .to_string();

        if decoded.is_empty() {
            if !out.is_empty() {
                out.push((0, String::new()));
            }
        } else if level == 4 {
            out.push((0, format!("• {decoded}")));
        } else {
            out.push((level, decoded));
        }
    }
    out
}

fn sanitize_pdf_latin1(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '€' => 'E',
            '•' => '-',
            '–' | '—' => '-',
            '’' | '‘' => '\'',
            '“' | '”' => '"',
            'œ' => 'o',
            'Œ' => 'O',
            c if (c as u32) <= 255 => c,
            _ => ' ',
        })
        .collect()
}

fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= max_chars {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(cur);
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

#[tauri::command]
pub fn export_regulation_pdf(
    state: State<'_, AppState>,
    id: String,
    dest_path: Option<String>,
) -> Result<String, String> {
    let (reg, org_name) = {
        let conn = state.db.lock();
        ensure_regulations_table(&conn)?;
        let reg = conn
            .query_row(
                "SELECT id, title, category, content_html, version, is_published, updated_by, created_at, updated_at
                 FROM regulations WHERE id = ?1",
                [&id],
                map_regulation,
            )
            .map_err(|_| "Règlement introuvable.".to_string())?;
        let org: String = conn
            .query_row("SELECT value FROM app_settings WHERE key = 'org_name'", [], |r| r.get(0))
            .unwrap_or_else(|_| "NDIMBELENTE".into());
        (reg, org)
    };

    let out_path = if let Some(p) = dest_path.filter(|s| !s.trim().is_empty()) {
        std::path::PathBuf::from(p)
    } else {
        let base_dir = dirs::download_dir()
            .or_else(dirs::desktop_dir)
            .unwrap_or_else(std::env::temp_dir);
        let safe_name: String = reg
            .title
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(50)
            .collect();
        base_dir.join(format!("Ndimbelente_{}_v{}.pdf", safe_name, reg.version))
    };

    let (doc, page1, layer1) =
        PdfDocument::new(&reg.title, Mm(210.0), Mm(297.0), "Layer 1");
    let font_regular = doc
        .add_builtin_font(BuiltinFont::Helvetica)
        .map_err(|e| e.to_string())?;
    let font_bold = doc
        .add_builtin_font(BuiltinFont::HelveticaBold)
        .map_err(|e| e.to_string())?;

    let mut current_layer = doc.get_page(page1).get_layer(layer1);
    let mut y = 278.0_f32;
    let margin_x = 18.0_f32;

    // Header
    current_layer.use_text(sanitize_pdf_latin1(&org_name), 11.0, Mm(margin_x), Mm(y), &font_bold);
    y -= 8.0;
    current_layer.use_text(sanitize_pdf_latin1(&reg.title), 18.0, Mm(margin_x), Mm(y), &font_bold);
    y -= 7.0;
    let meta_line = format!(
        "{}  |  Version {}  |  Mis a jour le {}",
        reg.category,
        reg.version,
        reg.updated_at.chars().take(10).collect::<String>()
    );
    current_layer.use_text(sanitize_pdf_latin1(&meta_line), 9.5, Mm(margin_x), Mm(y), &font_regular);
    y -= 10.0;

    let blocks = html_to_blocks(&reg.content_html);
    for (level, text) in blocks {
        let (size, line_h, max_chars, use_bold) = match level {
            1 => (15.0_f32, 7.5_f32, 65usize, true),
            2 => (13.0_f32, 6.5_f32, 75usize, true),
            3 => (11.5_f32, 6.0_f32, 82usize, true),
            _ => (10.5_f32, 5.4_f32, 92usize, false),
        };
        let wrapped = wrap_text(&sanitize_pdf_latin1(&text), max_chars);
        for line in wrapped {
            if y < 20.0 {
                let (p, l) = doc.add_page(Mm(210.0), Mm(297.0), "Layer 1");
                current_layer = doc.get_page(p).get_layer(l);
                y = 278.0;
            }
            if !line.is_empty() {
                current_layer.use_text(
                    line,
                    size,
                    Mm(margin_x),
                    Mm(y),
                    if use_bold { &font_bold } else { &font_regular },
                );
            }
            y -= line_h;
        }
        if level > 0 {
            y -= 1.5;
        }
    }

    let file = File::create(&out_path).map_err(|e| format!("Création PDF impossible: {e}"))?;
    doc.save(&mut BufWriter::new(file))
        .map_err(|e| format!("Enregistrement PDF impossible: {e}"))?;

    Ok(out_path.to_string_lossy().to_string())
}
