// One-shot script: ensures `members.password_hash` exists on the local SQLite DB,
// sets Argon2id default password `[CarteID]0000` for any member without a password,
// and writes a gitignored gzipped snapshot to `public/seed.db.gz` + `dist/public/seed.db.gz`
// for local static web testing on port 2003.

import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";

const dbPath =
  process.argv[2] || join(homedir(), "ndimbelente", "data", "ndimbelente.db");

if (!existsSync(dbPath)) {
  console.error(`Database not found at: ${dbPath}`);
  process.exit(1);
}

const db = new Database(dbPath);
try {
  db.run("ALTER TABLE members ADD COLUMN password_hash TEXT;");
} catch {
  // Column already exists
}

const rows = db
  .query(
    "SELECT id, card_number FROM members WHERE TRIM(COALESCE(password_hash, '')) = '' AND TRIM(COALESCE(card_number, '')) != ''"
  )
  .all();

const update = db.prepare("UPDATE members SET password_hash = ? WHERE id = ?");
const tx = db.transaction((list) => {
  for (const r of list) {
    const plain = `${String(r.card_number).trim()}0000`;
    const hash = Bun.password.hashSync(plain, {
      algorithm: "argon2id",
      memoryCost: 4096,
      timeCost: 1,
    });
    update.run(hash, r.id);
  }
});

tx(rows);
db.run("PRAGMA wal_checkpoint(FULL);");
const total = db.query("SELECT COUNT(*) AS n FROM members").get().n;
db.close();

console.log(
  `Backfilled default passwords ([CarteID]0000) for ${rows.length} member(s) (total members: ${total}).`
);

// Export gzipped snapshot for local port-2003 static web testing (gitignored).
const raw = readFileSync(dbPath);
const gz = Bun.gzipSync(raw);
for (const rel of ["public/seed.db.gz", "dist/public/seed.db.gz"]) {
  const out = resolve(rel);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, gz);
}
console.log(
  `Exported local web seed snapshot (${(gz.length / 1024).toFixed(1)} KB) to public/seed.db.gz & dist/public/seed.db.gz`
);
