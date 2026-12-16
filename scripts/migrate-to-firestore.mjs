#!/usr/bin/env bun
/**
 * Migrates collaboration commits & metadata from PostgreSQL (DATABASE_URL / PROD_DATABASE_URL)
 * into Firebase Cloud Firestore (`collab_commits/{id}` + `collab_commits/{id}/chunks/{i}` + `collab_meta/head`).
 *
 * Usage:
 *   bun run scripts/migrate-to-firestore.mjs
 */

import { SQL } from "bun";
import { gzipSync } from "node:zlib";

const projectId = (process.env.FIREBASE_PROJECT_ID || "dimbelente").trim();
const apiKey = (
  process.env.FIREBASE_API_KEY || "AIzaSyDKmmnUcTlpKKCLLGt6JxrhnmtsjYZ6vYY"
).trim();
const dbUrl = (
  process.env.PROD_DATABASE_URL ||
  process.env.DATABASE_URL ||
  ""
).trim();

const CHUNK_SIZE = 600_000; // 600 KB base64 chars per chunk (safely under 1 MiB Firestore limit)
const BASE_URL = `https://firestore.googleapis.com/v1/projects/${encodeURIComponent(
  projectId
)}/databases/(default)/documents`;

function toFirestoreValue(val) {
  if (val === null || val === undefined) return { nullValue: null };
  if (typeof val === "boolean") return { booleanValue: val };
  if (typeof val === "number" && Number.isInteger(val)) {
    return { integerValue: String(val) };
  }
  if (typeof val === "number") return { doubleValue: val };
  if (typeof val === "string") return { stringValue: val };
  if (Array.isArray(val)) {
    return { arrayValue: { values: val.map(toFirestoreValue) } };
  }
  if (typeof val === "object") {
    const fields = {};
    for (const [k, v] of Object.entries(val)) {
      fields[k] = toFirestoreValue(v);
    }
    return { mapValue: { fields } };
  }
  return { stringValue: String(val) };
}

function toFirestoreDoc(obj) {
  const fields = {};
  for (const [k, v] of Object.entries(obj)) {
    fields[k] = toFirestoreValue(v);
  }
  return { fields };
}

async function firestoreSet(docPath, data) {
  const url = `${BASE_URL}/${docPath}?key=${encodeURIComponent(apiKey)}`;
  const res = await fetch(url, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(toFirestoreDoc(data)),
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(`Firestore PATCH ${docPath} failed (${res.status}): ${text}`);
  }
  return res.json();
}

async function firestoreExists(docPath) {
  const url = `${BASE_URL}/${docPath}?key=${encodeURIComponent(apiKey)}`;
  const res = await fetch(url);
  return res.ok;
}

if (!dbUrl) {
  console.error(
    "[migrate-to-firestore] DATABASE_URL or PROD_DATABASE_URL is required."
  );
  process.exit(1);
}

const isTls =
  dbUrl.includes("sslmode=require") ||
  dbUrl.includes("sslmode=verify") ||
  dbUrl.includes("aivencloud.com");

const pg = new SQL({
  url: dbUrl,
  tls: isTls ? { rejectUnauthorized: false } : false,
  max: 1,
});

try {
  console.log(`[migrate-to-firestore] Reading commits from PostgreSQL...`);
  const headRows = await pg`SELECT commit_id FROM collab_head WHERE id = 1`;
  const headId = headRows?.[0]?.commit_id ? String(headRows[0].commit_id) : null;

  const commitRows = await pg`
    SELECT id, message, author_name, author_staff_id, created_at, parent_id, snapshot
    FROM collab_commits
    ORDER BY created_at ASC
  `;

  let keepCommits = 50;
  let pushRoleIds = [];
  let pushStaffIds = [];
  try {
    const settingsRows = await pg`SELECT key, value FROM collab_settings`;
    for (const row of settingsRows) {
      if (row.key === "keep_commits") keepCommits = Number(row.value) || 50;
      if (row.key === "push_role_ids") {
        try { pushRoleIds = JSON.parse(row.value); } catch {}
      }
      if (row.key === "push_staff_ids") {
        try { pushStaffIds = JSON.parse(row.value); } catch {}
      }
    }
  } catch {
    // ignore
  }

  console.log(
    `[migrate-to-firestore] Found ${commitRows.length} commit(s), head=${headId}.`
  );

  let migrated = 0;
  let skipped = 0;
  let latestCommit = null;

  for (const row of commitRows) {
    const id = String(row.id);
    const createdAt =
      row.created_at instanceof Date
        ? row.created_at.toISOString()
        : String(row.created_at || new Date().toISOString());

    let raw = row.snapshot;
    let buf;
    if (raw instanceof Uint8Array) buf = Buffer.from(raw);
    else if (Buffer.isBuffer(raw)) buf = raw;
    else if (typeof raw === "string") {
      buf = raw.startsWith("\\x")
        ? Buffer.from(raw.slice(2), "hex")
        : Buffer.from(raw, "base64");
    } else {
      throw new Error(`Unsupported snapshot format for commit ${id}`);
    }

    const isGzip = buf.length >= 2 && buf[0] === 0x1f && buf[1] === 0x8b;
    const gz = isGzip ? buf : gzipSync(buf, { level: 9 });
    const snapshotB64 = gz.toString("base64");
    const chunkCount = Math.max(1, Math.ceil(snapshotB64.length / CHUNK_SIZE));

    const docPath = `collab_commits/${encodeURIComponent(id)}`;
    const docData = {
      id,
      message: String(row.message || ""),
      authorName: row.author_name ? String(row.author_name) : "",
      authorStaffId: row.author_staff_id ? String(row.author_staff_id) : "",
      createdAt,
      parentId: row.parent_id ? String(row.parent_id) : "",
      chunkCount,
      sizeBytes: gz.length,
    };

    if (await firestoreExists(docPath)) {
      skipped++;
    } else {
      // Upload chunks first, then commit metadata doc
      for (let i = 0; i < chunkCount; i++) {
        const slice = snapshotB64.slice(i * CHUNK_SIZE, (i + 1) * CHUNK_SIZE);
        await firestoreSet(`${docPath}/chunks/${i}`, {
          index: i,
          data: slice,
        });
      }
      await firestoreSet(docPath, docData);
      migrated++;
      console.log(
        `  + Migrated ${id.slice(0, 8)} (${(gz.length / 1024).toFixed(1)} KB, ${chunkCount} chunk(s)) — ${docData.message}`
      );
    }

    if (id === headId || !latestCommit) {
      latestCommit = docData;
    }
  }

  const finalHeadId = headId || latestCommit?.id || "";
  if (finalHeadId) {
    await firestoreSet("collab_meta/head", {
      headCommitId: finalHeadId,
      commitCount: commitRows.length,
      updatedAt: latestCommit?.createdAt || new Date().toISOString(),
      updatedBy: latestCommit?.authorName || "",
      keepCommits,
      pushRoleIds,
      pushStaffIds,
    });
    console.log(
      `[migrate-to-firestore] Updated collab_meta/head -> ${finalHeadId} (${commitRows.length} commits).`
    );
  }

  console.log(
    `[migrate-to-firestore] Done! Migrated: ${migrated}, already present: ${skipped}.`
  );
} finally {
  await pg.close();
}
