// Build-time script for CI/CD (`web-firebase.yml`):
// Pulls the latest gzipped SQLite snapshot from `PROD_DATABASE_URL` (PostgreSQL `collab_head` -> `collab_commits`),
// ensures all members have Argon2id default passwords (`[CarteID]0000`), and writes `public/seed.db.gz`
// so the static web build ships ready for staff & member login.

import { SQL } from "bun";
import { Database } from "bun:sqlite";
import { mkdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const dbUrl = (process.env.PROD_DATABASE_URL || "").trim();
if (!dbUrl) {
  console.log("[export-prod-seed] PROD_DATABASE_URL not set — skipping static seed export.");
  process.exit(0);
}

const pg = new SQL(dbUrl);
try {
  const rows = await pg`
    SELECT c.id, c.snapshot
    FROM collab_head h
    JOIN collab_commits c ON c.id = h.commit_id
    WHERE h.id = 1
    LIMIT 1
  `;

  if (!rows || rows.length === 0 || !rows[0].snapshot) {
    console.log("[export-prod-seed] No head snapshot found in PROD_DATABASE_URL — skipping.");
    process.exit(0);
  }

  const commitId = rows[0].id;
  const gzBytes = new Uint8Array(rows[0].snapshot);
  const rawBytes = Bun.gunzipSync(gzBytes);

  // Backfill default member passwords (`[CarteID]0000`) if any member doesn't have one yet.
  const tmpPath = join(tmpdir(), `ndimbelente-seed-${Date.now()}.db`);
  writeFileSync(tmpPath, rawBytes);
  const sqlite = new Database(tmpPath);
  try {
    sqlite.run("ALTER TABLE members ADD COLUMN password_hash TEXT;");
  } catch {
    // Column already exists
  }
  const missing = sqlite
    .query(
      "SELECT id, card_number FROM members WHERE TRIM(COALESCE(password_hash, '')) = '' AND TRIM(COALESCE(card_number, '')) != ''"
    )
    .all();
  if (missing.length > 0) {
    const upd = sqlite.prepare("UPDATE members SET password_hash = ? WHERE id = ?");
    const tx = sqlite.transaction((list) => {
      for (const r of list) {
        const plain = `${String(r.card_number).trim()}0000`;
        const hash = Bun.password.hashSync(plain, {
          algorithm: "argon2id",
          memoryCost: 4096,
          timeCost: 1,
        });
        upd.run(hash, r.id);
      }
    });
    tx(missing);
    console.log(`[export-prod-seed] Backfilled default passwords for ${missing.length} member(s).`);
  }
  sqlite.run("PRAGMA wal_checkpoint(FULL);");
  sqlite.close();

  const finalGz = Bun.gzipSync(readFileSync(tmpPath));
  try {
    unlinkSync(tmpPath);
  } catch {
    // ignore cleanup error
  }

  const outPath = resolve("public/seed.db.gz");
  mkdirSync(dirname(outPath), { recursive: true });
  writeFileSync(outPath, finalGz);
  console.log(
    `[export-prod-seed] Wrote ${outPath} from commit ${commitId} (${(finalGz.length / 1024).toFixed(1)} KB).`
  );

  // Mask password in PROD_DATABASE_URL (never expose credentials in public web assets)
  let uriMasked = "postgres://***";
  try {
    const u = new URL(dbUrl);
    if (u.password) u.password = "***";
    uriMasked = decodeURIComponent(u.toString());
  } catch {
    uriMasked = dbUrl.replace(/:([^:@/]+)@/, ":***@");
  }

  // Export commit history metadata (no snapshot blobs) so the web Collaboration page
  // shows the exact same masked PostgreSQL URI and version history as the desktop app.
  const commitRows = await pg`
    SELECT id, message, author_name, author_staff_id, created_at, parent_id
    FROM collab_commits
    ORDER BY created_at DESC
    LIMIT 50
  `;
  const countRow = await pg`SELECT COUNT(*)::int AS n FROM collab_commits`;
  const totalCommits = Number(countRow?.[0]?.n ?? commitRows.length);

  const meta = {
    uriMasked,
    headCommitId: commitId,
    commitCount: totalCommits,
    commits: commitRows.map((c) => ({
      id: String(c.id),
      message: String(c.message || ""),
      authorName: c.author_name ? String(c.author_name) : null,
      authorStaffId: c.author_staff_id ? String(c.author_staff_id) : null,
      createdAt:
        c.created_at instanceof Date
          ? c.created_at.toISOString()
          : String(c.created_at || ""),
      parentId: c.parent_id ? String(c.parent_id) : null,
      isHead: String(c.id) === String(commitId),
    })),
  };

  const metaPath = resolve("public/collab-meta.json");
  writeFileSync(metaPath, JSON.stringify(meta, null, 2), "utf8");
  console.log(
    `[export-prod-seed] Wrote ${metaPath} (${totalCommits} commit(s), uri=${uriMasked}).`
  );
} finally {
  await pg.close();
}
