//! Firebase Cloud Firestore REST client for desktop collaboration sync.
//!
//! Uses the exact same schema as the static web app (`public/web-bridge.js`):
//! - `collab_meta/head`: `{ headCommitId, commitCount, updatedAt, updatedBy, keepCommits, pushRoleIds, pushStaffIds }`
//! - `collab_commits/{id}`: `{ id, message, authorName, authorStaffId, createdAt, parentId, chunkCount, sizeBytes }`
//! - `collab_commits/{id}/chunks/{i}`: `{ index, data }` (base64 of gzipped SQLite DB, 600 KB per chunk)

use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::time::Duration;

use super::remote::RemoteProbe;
use super::sync::CollabCommitInfo;

const CHUNK_SIZE: usize = 600_000;
const FALLBACK_PROJECT_ID: &str = "dimbelente";
const FALLBACK_API_KEY: &str = "AIzaSyDKmmnUcTlpKKCLLGt6JxrhnmtsjYZ6vYY";

pub fn default_project_id() -> String {
    std::env::var("FIREBASE_PROJECT_ID")
        .ok()
        .or_else(|| option_env!("FIREBASE_PROJECT_ID").map(String::from))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| FALLBACK_PROJECT_ID.to_string())
}

pub fn default_api_key() -> String {
    std::env::var("FIREBASE_API_KEY")
        .ok()
        .or_else(|| option_env!("FIREBASE_API_KEY").map(String::from))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| FALLBACK_API_KEY.to_string())
}

pub fn default_firestore_uri() -> String {
    format!("firestore://{}", default_project_id())
}

pub fn is_firestore_uri(uri: &str) -> bool {
    let t = uri.trim();
    t.is_empty() || t.starts_with("firestore://") || t.starts_with("firebase://")
}

fn project_from_uri(uri: &str) -> String {
    let t = uri.trim();
    if let Some(rest) = t
        .strip_prefix("firestore://")
        .or_else(|| t.strip_prefix("firebase://"))
    {
        let p = rest.trim().trim_matches('/');
        if !p.is_empty() {
            return p.to_string();
        }
    }
    default_project_id()
}

fn http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .context("Impossible de créer le client HTTP Firestore")
}

fn base_url(project_id: &str) -> String {
    format!(
        "https://firestore.googleapis.com/v1/projects/{}/databases/(default)/documents",
        project_id
    )
}

fn doc_url(project_id: &str, path: &str) -> String {
    format!("{}/{}?key={}", base_url(project_id), path, default_api_key())
}

fn get_str(fields: &Value, key: &str) -> Option<String> {
    fields
        .get(key)
        .and_then(|v| v.get("stringValue"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn get_int(fields: &Value, key: &str) -> Option<i64> {
    fields.get(key).and_then(|v| {
        v.get("integerValue")
            .and_then(|x| x.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| x.as_i64()))
    })
}

fn get_str_array(fields: &Value, key: &str) -> Vec<String> {
    fields
        .get(key)
        .and_then(|v| v.get("arrayValue"))
        .and_then(|v| v.get("values"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("stringValue").and_then(|s| s.as_str()))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct FirestoreLiveMeta {
    pub revision_id: String,
    pub updated_at: String,
    pub updated_by: Option<String>,
    pub chunk_count: i64,
}

pub fn get_live_meta(uri: &str) -> Result<Option<FirestoreLiveMeta>> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let res = client
        .get(doc_url(&project, "collab_live/state"))
        .send()
        .context("Lecture collab_live/state échouée")?;
    if res.status().as_u16() == 404 {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Ok(None);
    }
    let doc: Value = res.json()?;
    let Some(fields) = doc.get("fields") else {
        return Ok(None);
    };
    let Some(revision_id) = get_str(fields, "revisionId") else {
        return Ok(None);
    };
    Ok(Some(FirestoreLiveMeta {
        revision_id,
        updated_at: get_str(fields, "updatedAt").unwrap_or_default(),
        updated_by: get_str(fields, "updatedBy"),
        chunk_count: get_int(fields, "chunkCount").unwrap_or(0),
    }))
}

pub fn download_live_snapshot(uri: &str) -> Result<Option<(String, Vec<u8>)>> {
    let Some(meta) = get_live_meta(uri)? else {
        return Ok(None);
    };
    if meta.chunk_count <= 0 {
        return Ok(None);
    }
    let project = project_from_uri(uri);
    let client = http_client()?;
    let mut b64 = String::new();
    for i in 0..meta.chunk_count {
        let chunk_path = format!("collab_live/state/chunks/{i}");
        let cres = client
            .get(doc_url(&project, &chunk_path))
            .send()
            .with_context(|| format!("Téléchargement chunk live {i} échoué"))?;
        if !cres.status().is_success() {
            return Err(anyhow!("Chunk live {i} manquant ({})", cres.status()));
        }
        let cdoc: Value = cres.json()?;
        if let Some(part) = cdoc.get("fields").and_then(|f| get_str(f, "data")) {
            b64.push_str(&part);
        }
    }
    let bytes = B64
        .decode(b64.as_bytes())
        .context("Décodage base64 du snapshot live échoué")?;
    Ok(Some((meta.revision_id, bytes)))
}

pub fn push_live_snapshot(
    uri: &str,
    revision_id: &str,
    snapshot_gz: &[u8],
    author_name: Option<&str>,
) -> Result<()> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let b64 = B64.encode(snapshot_gz);
    let bytes = b64.as_bytes();
    let chunk_count = ((bytes.len() + CHUNK_SIZE - 1) / CHUNK_SIZE).max(1);

    for i in 0..chunk_count {
        let start = i * CHUNK_SIZE;
        let end = ((i + 1) * CHUNK_SIZE).min(bytes.len());
        let slice = std::str::from_utf8(&bytes[start..end]).unwrap_or("");
        let chunk_path = format!("collab_live/state/chunks/{i}");
        let payload = json!({
            "fields": {
                "index": { "integerValue": i.to_string() },
                "data": { "stringValue": slice }
            }
        });
        let res = client
            .patch(doc_url(&project, &chunk_path))
            .json(&payload)
            .send()
            .with_context(|| format!("Envoi chunk live {i} échoué"))?;
        if !res.status().is_success() {
            let code = res.status();
            let body = res.text().unwrap_or_default();
            return Err(anyhow!("Firestore live chunk {i} erreur ({code}): {body}"));
        }
    }

    let updated_at = chrono::Utc::now().to_rfc3339();
    let state_payload = json!({
        "fields": {
            "revisionId": { "stringValue": revision_id },
            "updatedAt": { "stringValue": updated_at },
            "updatedBy": { "stringValue": author_name.unwrap_or("") },
            "chunkCount": { "integerValue": chunk_count.to_string() },
            "sizeBytes": { "integerValue": snapshot_gz.len().to_string() }
        }
    });
    let res = client
        .patch(doc_url(&project, "collab_live/state"))
        .json(&state_payload)
        .send()
        .context("Mise à jour collab_live/state échouée")?;
    if !res.status().is_success() {
        let code = res.status();
        let body = res.text().unwrap_or_default();
        return Err(anyhow!("Firestore live state erreur ({code}): {body}"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FirestoreHead {
    pub head_commit_id: Option<String>,
    pub commit_count: i64,
    pub keep_commits: u32,
    pub push_role_ids: Vec<String>,
    pub push_staff_ids: Vec<String>,
}

pub fn get_head(uri: &str) -> Result<Option<FirestoreHead>> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let res = client
        .get(doc_url(&project, "collab_meta/head"))
        .send()
        .context("Connexion Firestore échouée")?;

    if res.status().as_u16() == 404 {
        return Ok(None);
    }
    if !res.status().is_success() {
        let code = res.status();
        let body = res.text().unwrap_or_default();
        return Err(anyhow!("Firestore erreur ({code}): {body}"));
    }

    let doc: Value = res.json()?;
    let Some(fields) = doc.get("fields") else {
        return Ok(None);
    };

    Ok(Some(FirestoreHead {
        head_commit_id: get_str(fields, "headCommitId"),
        commit_count: get_int(fields, "commitCount").unwrap_or(0),
        keep_commits: get_int(fields, "keepCommits").unwrap_or(50).max(1) as u32,
        push_role_ids: get_str_array(fields, "pushRoleIds"),
        push_staff_ids: get_str_array(fields, "pushStaffIds"),
    }))
}

pub fn probe(uri: &str) -> Result<RemoteProbe> {
    let head = get_head(uri)?;
    let head_id = head.as_ref().and_then(|h| h.head_commit_id.clone());
    let count = head.as_ref().map(|h| h.commit_count).unwrap_or(0);
    Ok(RemoteProbe {
        ok: true,
        has_head: head_id.is_some(),
        head_commit_id: head_id,
        commit_count: count,
        message: if count == 0 {
            "Firebase Firestore prêt pour le premier envoi.".into()
        } else {
            format!("{count} version(s) sur Firebase Firestore (temps réel actif).")
        },
    })
}

pub fn list_commits(uri: &str) -> Result<Vec<CollabCommitInfo>> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let head_id = get_head(uri)?.and_then(|h| h.head_commit_id);

    let url = format!(
        "{}/collab_commits?pageSize=200&key={}",
        base_url(&project),
        default_api_key()
    );
    let res = client.get(&url).send().context("Lecture des versions Firestore échouée")?;
    if res.status().as_u16() == 404 {
        return Ok(vec![]);
    }
    if !res.status().is_success() {
        let code = res.status();
        let body = res.text().unwrap_or_default();
        return Err(anyhow!("Firestore list_commits erreur ({code}): {body}"));
    }

    let body: Value = res.json()?;
    let mut out = Vec::new();
    if let Some(docs) = body.get("documents").and_then(|d| d.as_array()) {
        for d in docs {
            let Some(fields) = d.get("fields") else {
                continue;
            };
            let id = get_str(fields, "id").unwrap_or_else(|| {
                d.get("name")
                    .and_then(|n| n.as_str())
                    .and_then(|n| n.rsplit('/').next())
                    .unwrap_or("")
                    .to_string()
            });
            if id.is_empty() {
                continue;
            }
            out.push(CollabCommitInfo {
                is_head: head_id.as_deref() == Some(id.as_str()),
                id,
                message: get_str(fields, "message").unwrap_or_default(),
                author_name: get_str(fields, "authorName"),
                author_staff_id: get_str(fields, "authorStaffId"),
                created_at: get_str(fields, "createdAt").unwrap_or_default(),
                parent_id: get_str(fields, "parentId"),
            });
        }
    }

    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(out)
}

pub fn download_commit_snapshot(uri: &str, commit_id: &str) -> Result<Vec<u8>> {
    let project = project_from_uri(uri);
    let client = http_client()?;

    let commit_path = format!("collab_commits/{}", commit_id);
    let res = client
        .get(doc_url(&project, &commit_path))
        .send()
        .with_context(|| format!("Commit {commit_id} introuvable sur Firestore"))?;
    if !res.status().is_success() {
        return Err(anyhow!(
            "Commit {commit_id} introuvable sur Firestore ({})",
            res.status()
        ));
    }
    let doc: Value = res.json()?;
    let fields = doc
        .get("fields")
        .ok_or_else(|| anyhow!("Document commit Firestore invalide"))?;

    let chunk_count = get_int(fields, "chunkCount").unwrap_or(0);
    let mut b64 = String::new();
    if chunk_count > 0 {
        for i in 0..chunk_count {
            let chunk_path = format!("collab_commits/{}/chunks/{}", commit_id, i);
            let cres = client
                .get(doc_url(&project, &chunk_path))
                .send()
                .with_context(|| format!("Téléchargement chunk {i} échoué"))?;
            if !cres.status().is_success() {
                return Err(anyhow!(
                    "Chunk {i} manquant pour le commit {commit_id} ({})",
                    cres.status()
                ));
            }
            let cdoc: Value = cres.json()?;
            if let Some(part) = cdoc.get("fields").and_then(|f| get_str(f, "data")) {
                b64.push_str(&part);
            }
        }
    } else if let Some(inline) = get_str(fields, "snapshotB64") {
        b64 = inline;
    } else {
        return Err(anyhow!("Snapshot vide dans Firestore pour {commit_id}"));
    }

    B64.decode(b64.as_bytes())
        .context("Décodage base64 du snapshot Firestore échoué")
}

fn str_array_val(items: &[String]) -> Value {
    let vals: Vec<Value> = items.iter().map(|s| json!({ "stringValue": s })).collect();
    json!({ "arrayValue": { "values": vals } })
}

pub fn push_snapshot(
    uri: &str,
    commit_id: &str,
    snapshot_gz: &[u8],
    message: &str,
    author_name: Option<&str>,
    author_staff_id: Option<&str>,
    keep_commits: u32,
) -> Result<u64> {
    let project = project_from_uri(uri);
    let client = http_client()?;

    let existing_head = get_head(uri).ok().flatten();
    let parent_id = existing_head
        .as_ref()
        .and_then(|h| h.head_commit_id.clone())
        .unwrap_or_default();
    let prev_count = existing_head.as_ref().map(|h| h.commit_count).unwrap_or(0);
    let push_role_ids = existing_head
        .as_ref()
        .map(|h| h.push_role_ids.clone())
        .unwrap_or_default();
    let push_staff_ids = existing_head
        .as_ref()
        .map(|h| h.push_staff_ids.clone())
        .unwrap_or_default();

    let b64 = B64.encode(snapshot_gz);
    let bytes = b64.as_bytes();
    let chunk_count = ((bytes.len() + CHUNK_SIZE - 1) / CHUNK_SIZE).max(1);

    // 1. Upload chunks
    for i in 0..chunk_count {
        let start = i * CHUNK_SIZE;
        let end = ((i + 1) * CHUNK_SIZE).min(bytes.len());
        let slice = std::str::from_utf8(&bytes[start..end]).unwrap_or("");
        let chunk_path = format!("collab_commits/{}/chunks/{}", commit_id, i);
        let payload = json!({
            "fields": {
                "index": { "integerValue": i.to_string() },
                "data": { "stringValue": slice }
            }
        });
        let res = client
            .patch(doc_url(&project, &chunk_path))
            .json(&payload)
            .send()
            .with_context(|| format!("Envoi chunk {i} vers Firestore échoué"))?;
        if !res.status().is_success() {
            let code = res.status();
            let body = res.text().unwrap_or_default();
            return Err(anyhow!("Firestore chunk {i} erreur ({code}): {body}"));
        }
    }

    // 2. Write commit metadata doc
    let created_at = chrono::Utc::now().to_rfc3339();
    let commit_path = format!("collab_commits/{}", commit_id);
    let commit_payload = json!({
        "fields": {
            "id": { "stringValue": commit_id },
            "message": { "stringValue": message },
            "authorName": { "stringValue": author_name.unwrap_or("") },
            "authorStaffId": { "stringValue": author_staff_id.unwrap_or("") },
            "createdAt": { "stringValue": created_at },
            "parentId": { "stringValue": parent_id },
            "chunkCount": { "integerValue": chunk_count.to_string() },
            "sizeBytes": { "integerValue": snapshot_gz.len().to_string() }
        }
    });
    let res = client
        .patch(doc_url(&project, &commit_path))
        .json(&commit_payload)
        .send()
        .context("Création du commit Firestore échouée")?;
    if !res.status().is_success() {
        let code = res.status();
        let body = res.text().unwrap_or_default();
        return Err(anyhow!("Firestore commit erreur ({code}): {body}"));
    }

    // 3. Advance collab_meta/head
    let head_payload = json!({
        "fields": {
            "headCommitId": { "stringValue": commit_id },
            "commitCount": { "integerValue": (prev_count + 1).to_string() },
            "updatedAt": { "stringValue": created_at },
            "updatedBy": { "stringValue": author_name.unwrap_or("") },
            "keepCommits": { "integerValue": keep_commits.max(1).to_string() },
            "pushRoleIds": str_array_val(&push_role_ids),
            "pushStaffIds": str_array_val(&push_staff_ids)
        }
    });
    let res = client
        .patch(doc_url(&project, "collab_meta/head"))
        .json(&head_payload)
        .send()
        .context("Mise à jour de collab_meta/head échouée")?;
    if !res.status().is_success() {
        let code = res.status();
        let body = res.text().unwrap_or_default();
        return Err(anyhow!("Firestore head erreur ({code}): {body}"));
    }

    Ok(0)
}

pub fn cleanup_old_commits(uri: &str, keep: u32) -> Result<u64> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let commits = list_commits(uri)?;
    let keep = keep.max(1) as usize;
    if commits.len() <= keep {
        return Ok(0);
    }
    let mut deleted = 0u64;
    for c in commits.iter().skip(keep) {
        if c.is_head {
            continue;
        }
        let path = format!("collab_commits/{}", c.id);
        if let Ok(r) = client.delete(doc_url(&project, &path)).send() {
            if r.status().is_success() {
                deleted += 1;
            }
        }
    }
    Ok(deleted)
}

pub fn clear_remote(uri: &str) -> Result<()> {
    let project = project_from_uri(uri);
    let client = http_client()?;
    let commits = list_commits(uri).unwrap_or_default();
    for c in commits {
        let path = format!("collab_commits/{}", c.id);
        let _ = client.delete(doc_url(&project, &path)).send();
    }
    let head_payload = json!({
        "fields": {
            "headCommitId": { "stringValue": "" },
            "commitCount": { "integerValue": "0" },
            "updatedAt": { "stringValue": chrono::Utc::now().to_rfc3339() },
            "updatedBy": { "stringValue": "" },
            "keepCommits": { "integerValue": "50" },
            "pushRoleIds": str_array_val(&[]),
            "pushStaffIds": str_array_val(&[])
        }
    });
    let _ = client
        .patch(doc_url(&project, "collab_meta/head"))
        .json(&head_payload)
        .send();
    Ok(())
}
