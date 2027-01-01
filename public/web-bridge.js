// Browser-only Tauri bridge powered by sql.js (SQLite WASM) + IndexedDB + Firebase Storage/Firestore.
// Automatically skips execution when running inside the native Tauri desktop app.

(function () {
  if (typeof window === "undefined" || window.__TAURI__) {
    return;
  }

  const SESSION_STORAGE_KEY = "ndimbelente.web.session";
  const IDB_NAME = "ndimbelente_web_db";
  const IDB_STORE = "snapshots";
  const IDB_KEY = "current_sqlite";
  const MEMBER_PREFIX = "member:";
  const PERIOD_MONTHS = [1, 3, 5, 7, 9, 11];
  const PERIOD_LABELS = {
    1: "Jan",
    3: "Mar",
    5: "Mai",
    7: "Jui",
    9: "Sep",
    11: "Nov",
  };

  const CHUNK_SIZE = 600000;
  let dbPromise = null;
  let dbInstance = null;
  let sqlModule = null;
  let firebaseCtx = null;
  let remoteHeadMeta = null;
  let realtimeUnsub = null;
  let localDirty = false;
  let localChangeCount = 0;
  let autoPushTimer = null;
  let pushInFlight = false;
  let lastPushedCommitId = null;

  const tauriListeners = new Map();
  function emitTauriEvent(name, payload) {
    const list = tauriListeners.get(name);
    if (!list) return;
    for (const fn of list) {
      try {
        fn({ event: name, payload });
      } catch {
        // ignore listener error
      }
    }
  }

  function bytesToBase64(bytes) {
    let binary = "";
    const step = 0x8000;
    for (let i = 0; i < bytes.length; i += step) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + step));
    }
    return btoa(binary);
  }

  function base64ToBytes(b64) {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }

  // ── Helpers ────────────────────────────────────────────────────────────────
  const nowIso = () => new Date().toISOString().slice(0, 19);
  const uuid = () =>
    crypto.randomUUID
      ? crypto.randomUUID()
      : "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
          const r = (Math.random() * 16) | 0;
          return (c === "x" ? r : (r & 0x3) | 0x8).toString(16);
        });

  function periodDueBase(monthly) {
    return Number(monthly) || 20;
  }

  function composeFullName(last, first) {
    return `${(last || "").trim()} ${(first || "").trim()}`.trim();
  }

  function verifyPassword(plain, hash) {
    if (!hash) return false;
    if (window.__NDIMBELENTE_CRYPTO__?.verifyPassword) {
      return window.__NDIMBELENTE_CRYPTO__.verifyPassword(plain, hash);
    }
    return false;
  }

  function hashPassword(plain) {
    if (window.__NDIMBELENTE_CRYPTO__?.hashPassword) {
      return window.__NDIMBELENTE_CRYPTO__.hashPassword(plain);
    }
    throw new Error("Crypto WASM non initialisé");
  }

  async function gunzip(bytes) {
    const ds = new DecompressionStream("gzip");
    const stream = new Blob([bytes]).stream().pipeThrough(ds);
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }

  async function gzip(bytes) {
    const cs = new CompressionStream("gzip");
    const stream = new Blob([bytes]).stream().pipeThrough(cs);
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }

  // ── IndexedDB persistence ──────────────────────────────────────────────────
  function openIdb() {
    return new Promise((resolve, reject) => {
      const req = indexedDB.open(IDB_NAME, 1);
      req.onupgradeneeded = () => {
        if (!req.result.objectStoreNames.contains(IDB_STORE)) {
          req.result.createObjectStore(IDB_STORE);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  }

  async function idbGet(key) {
    try {
      const idb = await openIdb();
      return await new Promise((resolve, reject) => {
        const tx = idb.transaction(IDB_STORE, "readonly");
        const req = tx.objectStore(IDB_STORE).get(key);
        req.onsuccess = () => resolve(req.result || null);
        req.onerror = () => reject(req.error);
      });
    } catch {
      return null;
    }
  }

  async function idbSet(key, val) {
    try {
      const idb = await openIdb();
      await new Promise((resolve, reject) => {
        const tx = idb.transaction(IDB_STORE, "readwrite");
        tx.objectStore(IDB_STORE).put(val, key);
        tx.oncomplete = () => resolve();
        tx.onerror = () => reject(tx.error);
      });
    } catch {
      // Ignore quota / private browsing errors
    }
  }

  async function persistDb() {
    if (!dbInstance) return;
    await idbSet(IDB_KEY, dbInstance.export());
  }

  // ── Firebase init (lazy ESM from CDN) ──────────────────────────────────────
  async function initFirebase() {
    if (firebaseCtx) return firebaseCtx;
    const cfg = window.__NDIMBELENTE_FIREBASE_CONFIG__;
    if (!cfg || !cfg.apiKey) return null;
    try {
      const [appMod, storageMod, fsMod] = await Promise.all([
        import("https://www.gstatic.com/firebasejs/11.0.2/firebase-app.js"),
        import("https://www.gstatic.com/firebasejs/11.0.2/firebase-storage.js"),
        import("https://www.gstatic.com/firebasejs/11.0.2/firebase-firestore.js"),
      ]);
      const app = appMod.initializeApp(cfg);
      try {
        const analyticsMod = await import(
          "https://www.gstatic.com/firebasejs/11.0.2/firebase-analytics.js"
        );
        if (await analyticsMod.isSupported()) {
          analyticsMod.getAnalytics(app);
        }
      } catch {
        // Analytics optional (blocked by adblock or unsupported environment)
      }
      firebaseCtx = {
        app,
        storage: storageMod.getStorage(app),
        storageMod,
        db: fsMod.getFirestore(app),
        fsMod,
        projectId: cfg.projectId,
      };
      return firebaseCtx;
    } catch (e) {
      console.warn("[web-bridge] Firebase init skipped:", e);
      return null;
    }
  }

  async function fetchFirestoreHead(fb) {
    if (!fb) return null;
    try {
      const snap = await fb.fsMod.getDoc(fb.fsMod.doc(fb.db, "collab_meta", "head"));
      if (snap.exists()) {
        remoteHeadMeta = snap.data();
        return remoteHeadMeta;
      }
    } catch (e) {
      console.warn("[web-bridge] fetchFirestoreHead error:", e);
    }
    return null;
  }

  async function fetchFirestoreCommitSnapshot(fb, commitId) {
    if (!fb || !commitId) return null;
    const commitRef = fb.fsMod.doc(fb.db, "collab_commits", commitId);
    const commitSnap = await fb.fsMod.getDoc(commitRef);
    if (!commitSnap.exists()) return null;
    const data = commitSnap.data();
    const chunkCount = Number(data.chunkCount || 0);
    let b64 = "";
    if (chunkCount > 0) {
      const chunkPromises = [];
      for (let i = 0; i < chunkCount; i++) {
        chunkPromises.push(
          fb.fsMod.getDoc(fb.fsMod.doc(fb.db, "collab_commits", commitId, "chunks", String(i)))
        );
      }
      const chunkSnaps = await Promise.all(chunkPromises);
      for (const cs of chunkSnaps) {
        if (!cs.exists()) throw new Error("Chunk manquant pour la version " + commitId);
        b64 += cs.data().data || "";
      }
    } else if (data.snapshotB64) {
      b64 = data.snapshotB64;
    } else {
      return null;
    }
    const gzBytes = base64ToBytes(b64);
    const isGzip = gzBytes.length >= 2 && gzBytes[0] === 0x1f && gzBytes[1] === 0x8b;
    return isGzip ? await gunzip(gzBytes) : gzBytes;
  }

  async function fetchFirestoreLiveMeta(fb) {
    if (!fb) return null;
    try {
      const snap = await fb.fsMod.getDoc(fb.fsMod.doc(fb.db, "collab_live", "state"));
      return snap.exists() ? snap.data() : null;
    } catch {
      return null;
    }
  }

  async function fetchFirestoreLiveSnapshot(fb) {
    if (!fb) return null;
    const meta = await fetchFirestoreLiveMeta(fb);
    if (!meta || !meta.revisionId) return null;
    const chunkCount = Number(meta.chunkCount || 0);
    if (chunkCount <= 0) return null;
    const chunkPromises = [];
    for (let i = 0; i < chunkCount; i++) {
      chunkPromises.push(
        fb.fsMod.getDoc(fb.fsMod.doc(fb.db, "collab_live", "state", "chunks", String(i)))
      );
    }
    const chunkSnaps = await Promise.all(chunkPromises);
    let b64 = "";
    for (const cs of chunkSnaps) {
      if (!cs.exists()) return null;
      b64 += cs.data().data || "";
    }
    const gzBytes = base64ToBytes(b64);
    const isGzip = gzBytes.length >= 2 && gzBytes[0] === 0x1f && gzBytes[1] === 0x8b;
    const bytes = isGzip ? await gunzip(gzBytes) : gzBytes;
    return { revisionId: meta.revisionId, bytes };
  }

  async function fetchRemoteSnapshotBytes() {
    const fb = await initFirebase();
    if (fb) {
      // 1. Primary: Real-time live state (`collab_live/state`)
      try {
        const live = await fetchFirestoreLiveSnapshot(fb);
        if (live?.bytes) {
          localStorage.setItem("ndimbelente.web.lastLiveRev", live.revisionId);
          return live.bytes;
        }
      } catch (e) {
        console.warn("[web-bridge] Firestore live fetch failed:", e);
      }
      // 2. Fallback: Latest backup commit (`collab_meta/head`)
      try {
        const head = await fetchFirestoreHead(fb);
        if (head?.headCommitId) {
          const bytes = await fetchFirestoreCommitSnapshot(fb, head.headCommitId);
          if (bytes) {
            localStorage.setItem("ndimbelente.web.lastCommit", head.headCommitId);
            return bytes;
          }
        }
      } catch (e) {
        console.warn("[web-bridge] Firestore head snapshot fetch failed:", e);
      }
    }
    // 3. Fallback: static `/public/seed.db.gz` if present
    try {
      const res = await fetch("/public/seed.db.gz", { cache: "no-store" });
      if (res.ok) {
        const buf = new Uint8Array(await res.arrayBuffer());
        return await gunzip(buf);
      }
    } catch {
      // No seed file
    }
    return null;
  }

  async function applyRemoteSnapshotBytes(rawBytes, commitId) {
    if (!rawBytes || !sqlModule) return;
    const nextDb = new sqlModule.Database(new Uint8Array(rawBytes));
    ensureSchemaAndSeed(nextDb);
    if (dbInstance) {
      try {
        dbInstance.close();
      } catch {}
    }
    dbInstance = nextDb;
    await persistDb();
    if (commitId) {
      localStorage.setItem("ndimbelente.web.lastCommit", commitId);
    }
    localDirty = false;
    localChangeCount = 0;
  }

  function startRealtimeFirestoreSync(fb) {
    if (!fb || realtimeUnsub) return;
    try {
      const liveRef = fb.fsMod.doc(fb.db, "collab_live", "state");
      const unsubLive = fb.fsMod.onSnapshot(
        liveRef,
        async (snap) => {
          if (!snap.exists()) return;
          const live = snap.data();
          const remoteRev = live.revisionId;
          const localRev = localStorage.getItem("ndimbelente.web.lastLiveRev");
          if (
            remoteRev &&
            remoteRev !== localRev &&
            remoteRev !== lastPushedCommitId &&
            !pushInFlight
          ) {
            try {
              const res = await fetchFirestoreLiveSnapshot(fb);
              if (res?.bytes) {
                await applyRemoteSnapshotBytes(res.bytes, null);
                localStorage.setItem("ndimbelente.web.lastLiveRev", res.revisionId);
                emitTauriEvent("collab://remote-push", {
                  revisionId: res.revisionId,
                  updatedBy: live.updatedBy || "",
                  autoSynced: true,
                });
              }
            } catch (e) {
              console.warn("[web-bridge] Live auto-pull failed:", e);
            }
          }
        },
        (err) => {
          console.warn("[web-bridge] Realtime live listener error:", err);
        }
      );
      const headRef = fb.fsMod.doc(fb.db, "collab_meta", "head");
      const unsubHead = fb.fsMod.onSnapshot(headRef, (snap) => {
        if (snap.exists()) remoteHeadMeta = snap.data();
      });
      realtimeUnsub = () => {
        unsubLive();
        unsubHead();
      };
    } catch (e) {
      console.warn("[web-bridge] Could not start realtime listener:", e);
    }
  }

  async function pushFirestoreLive() {
    if (currentMemberId()) return;
    const fb = await initFirebase();
    if (!fb || !dbInstance) return;

    pushInFlight = true;
    try {
      const staffId = getSessionRaw();
      let authorName = "Web";
      if (staffId && !staffId.startsWith(MEMBER_PREFIX)) {
        const sRow = queryOne(dbInstance, "SELECT full_name FROM staff WHERE id = ?", [staffId]);
        if (sRow?.full_name) authorName = String(sRow.full_name);
      }
      const gz = await gzip(dbInstance.export());
      const b64 = bytesToBase64(gz);
      const chunkCount = Math.max(1, Math.ceil(b64.length / CHUNK_SIZE));
      const revId = uuid();
      const updatedAt = new Date().toISOString();
      lastPushedCommitId = revId;

      const chunkWrites = [];
      for (let i = 0; i < chunkCount; i++) {
        const slice = b64.slice(i * CHUNK_SIZE, (i + 1) * CHUNK_SIZE);
        chunkWrites.push(
          fb.fsMod.setDoc(
            fb.fsMod.doc(fb.db, "collab_live", "state", "chunks", String(i)),
            { index: i, data: slice }
          )
        );
      }
      await Promise.all(chunkWrites);

      await fb.fsMod.setDoc(fb.fsMod.doc(fb.db, "collab_live", "state"), {
        revisionId: revId,
        updatedAt,
        updatedBy: authorName,
        chunkCount,
        sizeBytes: gz.length,
      });

      localStorage.setItem("ndimbelente.web.lastLiveRev", revId);
      localDirty = false;
      localChangeCount = 0;
    } finally {
      pushInFlight = false;
    }
  }

  async function pushFirestoreCommit(message) {
    if (currentMemberId()) {
      throw new Error("Les membres sont en lecture seule (réception uniquement).");
    }
    const fb = await initFirebase();
    if (!fb) throw new Error("Firebase non configuré");
    if (!dbInstance) throw new Error("Base locale non initialisée");

    pushInFlight = true;
    try {
      const staffId = getSessionRaw();
      let authorName = "Web";
      if (staffId && !staffId.startsWith(MEMBER_PREFIX)) {
        const sRow = queryOne(dbInstance, "SELECT full_name FROM staff WHERE id = ?", [staffId]);
        if (sRow?.full_name) authorName = String(sRow.full_name);
      }

      const gz = await gzip(dbInstance.export());
      const b64 = bytesToBase64(gz);
      const chunkCount = Math.max(1, Math.ceil(b64.length / CHUNK_SIZE));
      const commitId = uuid();
      const createdAt = new Date().toISOString();
      lastPushedCommitId = commitId;

      // 1. Upload chunks in parallel
      const chunkWrites = [];
      for (let i = 0; i < chunkCount; i++) {
        const slice = b64.slice(i * CHUNK_SIZE, (i + 1) * CHUNK_SIZE);
        chunkWrites.push(
          fb.fsMod.setDoc(
            fb.fsMod.doc(fb.db, "collab_commits", commitId, "chunks", String(i)),
            { index: i, data: slice }
          )
        );
      }
      await Promise.all(chunkWrites);

      // 2. Atomically record commit + advance collab_meta/head in a Firestore transaction
      const headRef = fb.fsMod.doc(fb.db, "collab_meta", "head");
      const commitRef = fb.fsMod.doc(fb.db, "collab_commits", commitId);
      await fb.fsMod.runTransaction(fb.db, async (tx) => {
        const headSnap = await tx.get(headRef);
        const prev = headSnap.exists() ? headSnap.data() : {};
        const prevHeadId = prev.headCommitId || "";
        const prevCount = Number(prev.commitCount || 0);
        const keepCommits = Number(prev.keepCommits || 50);

        tx.set(commitRef, {
          id: commitId,
          message: message || "Synchronisation automatique",
          authorName,
          authorStaffId: staffId || "",
          createdAt,
          parentId: prevHeadId,
          chunkCount,
          sizeBytes: gz.length,
        });

        tx.set(headRef, {
          headCommitId: commitId,
          commitCount: prevCount + 1,
          updatedAt: createdAt,
          updatedBy: authorName,
          keepCommits,
          pushRoleIds: prev.pushRoleIds || [],
          pushStaffIds: prev.pushStaffIds || [],
        });
      });

      localStorage.setItem("ndimbelente.web.lastCommit", commitId);
      localDirty = false;
      localChangeCount = 0;
      remoteHeadMeta = {
        ...(remoteHeadMeta || {}),
        headCommitId: commitId,
        commitCount: Number(remoteHeadMeta?.commitCount || 0) + 1,
        updatedAt: createdAt,
        updatedBy: authorName,
      };
      return { commitId, cleaned: 0 };
    } finally {
      pushInFlight = false;
    }
  }

  function scheduleAutoPush(_reason) {
    if (currentMemberId()) return;
    localDirty = true;
    localChangeCount += 1;
    if (autoPushTimer) clearTimeout(autoPushTimer);
    autoPushTimer = setTimeout(async () => {
      autoPushTimer = null;
      if (!localDirty || pushInFlight || currentMemberId()) return;
      try {
        await pushFirestoreLive();
      } catch (e) {
        console.warn("[web-bridge] Live sync deferred (will retry):", e);
      }
    }, 1000);
  }

  window.addEventListener("online", () => {
    if (localDirty && !pushInFlight && !currentMemberId()) {
      scheduleAutoPush("Synchronisation après reconnexion");
    }
  });

  // ── sql.js loader + schema ─────────────────────────────────────────────────
  function loadSqlJsScript() {
    if (window.initSqlJs) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const s = document.createElement("script");
      s.src = "https://cdnjs.cloudflare.com/ajax/libs/sql.js/1.10.3/sql-wasm.js";
      s.onload = () => resolve();
      s.onerror = () => reject(new Error("Impossible de charger sql.js (SQLite WASM)"));
      document.head.appendChild(s);
    });
  }

  const BASE_SCHEMA = `
    CREATE TABLE IF NOT EXISTS roles (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, permissions_json TEXT NOT NULL, created_at TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS staff (id TEXT PRIMARY KEY, username TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, full_name TEXT NOT NULL, first_name TEXT NOT NULL DEFAULT '', last_name TEXT NOT NULL DEFAULT '', phone TEXT, role_id TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, recovery_school_hash TEXT, recovery_color_hash TEXT);
    CREATE TABLE IF NOT EXISTS member_roles (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, permissions_json TEXT NOT NULL, created_at TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS members (id TEXT PRIMARY KEY, card_number TEXT NOT NULL UNIQUE, last_name TEXT NOT NULL, first_name TEXT NOT NULL, adhesion_fee REAL NOT NULL DEFAULT 0, address TEXT, address_complement TEXT, postal_code TEXT, city TEXT, phone TEXT, email TEXT, bank_transfer_status TEXT, status TEXT NOT NULL DEFAULT 'active', notes TEXT, member_role_id TEXT, payment_method TEXT NOT NULL DEFAULT 'cash', password_hash TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS contribution_years (id TEXT PRIMARY KEY, year INTEGER NOT NULL UNIQUE, monthly_amount REAL NOT NULL DEFAULT 20, sheet_label TEXT);
    CREATE TABLE IF NOT EXISTS contribution_periods (id TEXT PRIMARY KEY, year_id TEXT NOT NULL, period_month INTEGER NOT NULL, label TEXT NOT NULL, meeting_date TEXT, collect_start TEXT DEFAULT '14:30', collect_end TEXT DEFAULT '15:30', sort_order INTEGER DEFAULT 0, label_color TEXT, UNIQUE(year_id, period_month));
    CREATE TABLE IF NOT EXISTS member_period_entries (id TEXT PRIMARY KEY, member_id TEXT NOT NULL, period_id TEXT NOT NULL, amount_due REAL NOT NULL, amount_paid REAL, note TEXT, UNIQUE(member_id, period_id));
    CREATE TABLE IF NOT EXISTS member_year_meta (id TEXT PRIMARY KEY, member_id TEXT NOT NULL, year_id TEXT NOT NULL, prior_december_debt REAL NOT NULL DEFAULT 0, ristourne REAL NOT NULL DEFAULT 0, total_paid REAL NOT NULL DEFAULT 0, december_debt REAL NOT NULL DEFAULT 0, UNIQUE(member_id, year_id));
    CREATE TABLE IF NOT EXISTS app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS activity_log (id TEXT PRIMARY KEY, created_at TEXT NOT NULL, staff_id TEXT, staff_name TEXT, area TEXT NOT NULL, action TEXT NOT NULL, summary TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS regulations (id TEXT PRIMARY KEY, title TEXT NOT NULL, category TEXT NOT NULL DEFAULT 'Règlement intérieur', content_html TEXT NOT NULL DEFAULT '', version TEXT NOT NULL DEFAULT '1.0', is_published INTEGER NOT NULL DEFAULT 1, updated_by TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
  `;

  function ensureSchemaAndSeed(db) {
    db.run(BASE_SCHEMA);
    try {
      db.run("ALTER TABLE members ADD COLUMN password_hash TEXT;");
    } catch {
      // Column already exists
    }
    const roleCount = scalar(db, "SELECT COUNT(*) FROM roles") || 0;
    if (roleCount === 0) {
      const now = nowIso();
      const roles = [
        ["Commissaire aux comptes", '["*"]'],
        [
          "Trésorier",
          '["members:read","members:write","cotisations:read","cotisations:write","planning:read","planning:write","analytics:read","excel:import","excel:export","collab:push"]',
        ],
        [
          "Adjoint",
          '["members:read","members:write","cotisations:read","cotisations:write","planning:read","planning:write","analytics:read","collab:push"]',
        ],
        ["Staff", '["members:read","cotisations:read","analytics:read"]'],
      ];
      for (const [name, perms] of roles) {
        db.run(
          "INSERT OR IGNORE INTO roles (id, name, permissions_json, created_at) VALUES (?, ?, ?, ?)",
          [uuid(), name, perms, now]
        );
      }
    }
    ensureYearSync(db, new Date().getFullYear());
  }

  async function getDb() {
    if (dbInstance) return dbInstance;
    if (dbPromise) return dbPromise;
    dbPromise = (async () => {
      await loadSqlJsScript();
      const SQL = await window.initSqlJs({
        locateFile: (file) =>
          `https://cdnjs.cloudflare.com/ajax/libs/sql.js/1.10.3/${file}`,
      });
      sqlModule = SQL;
      const fb = await initFirebase();
      let raw = await idbGet(IDB_KEY);
      let db = raw ? new SQL.Database(new Uint8Array(raw)) : null;

      // Always check Firestore head on startup so cached IndexedDB is never stale.
      let needRemote = !db;
      if (db) {
        ensureSchemaAndSeed(db);
        const staffCount = Number(scalar(db, "SELECT COUNT(*) FROM staff") || 0);
        if (staffCount === 0) {
          needRemote = true;
        } else if (fb) {
          const liveMeta = await fetchFirestoreLiveMeta(fb);
          const localRev = localStorage.getItem("ndimbelente.web.lastLiveRev");
          if (liveMeta?.revisionId && liveMeta.revisionId !== localRev) {
            needRemote = true;
          } else {
            const head = await fetchFirestoreHead(fb);
            const localCommit = localStorage.getItem("ndimbelente.web.lastCommit");
            if (!liveMeta && head?.headCommitId && head.headCommitId !== localCommit) {
              needRemote = true;
            }
          }
        }
      }

      if (needRemote) {
        const remote = await fetchRemoteSnapshotBytes();
        if (remote) {
          if (db) {
            try { db.close(); } catch {}
          }
          db = new SQL.Database(new Uint8Array(remote));
        } else if (!db) {
          db = new SQL.Database();
        }
      }
      ensureSchemaAndSeed(db);
      dbInstance = db;
      await persistDb();
      if (fb) startRealtimeFirestoreSync(fb);
      return db;
    })();
    return dbPromise;
  }

  // ── SQLite query helpers ───────────────────────────────────────────────────
  function queryAll(db, sql, params = []) {
    const stmt = db.prepare(sql);
    stmt.bind(params);
    const out = [];
    while (stmt.step()) {
      out.push(stmt.getAsObject());
    }
    stmt.free();
    return out;
  }

  function queryOne(db, sql, params = []) {
    const rows = queryAll(db, sql, params);
    return rows.length ? rows[0] : null;
  }

  function scalar(db, sql, params = []) {
    const stmt = db.prepare(sql);
    stmt.bind(params);
    const val = stmt.step() ? stmt.get()[0] : null;
    stmt.free();
    return val;
  }

  function ensureYearSync(db, year) {
    const existing = queryOne(
      db,
      "SELECT id FROM contribution_years WHERE year = ?",
      [year]
    );
    if (existing) return existing.id;
    const yid = uuid();
    db.run(
      "INSERT INTO contribution_years (id, year, monthly_amount, sheet_label) VALUES (?, ?, 20, ?)",
      [yid, year, String(year)]
    );
    PERIOD_MONTHS.forEach((m, idx) => {
      db.run(
        "INSERT OR IGNORE INTO contribution_periods (id, year_id, period_month, label, meeting_date, collect_start, collect_end, sort_order) VALUES (?, ?, ?, ?, ?, '14:30', '15:30', ?)",
        [uuid(), yid, m, PERIOD_LABELS[m] || `M${m}`, "", idx]
      );
    });
    return yid;
  }

  // ── Session helpers ────────────────────────────────────────────────────────
  function getSessionRaw() {
    return localStorage.getItem(SESSION_STORAGE_KEY) || null;
  }

  function setSessionRaw(val) {
    if (val) localStorage.setItem(SESSION_STORAGE_KEY, val);
    else localStorage.removeItem(SESSION_STORAGE_KEY);
  }

  function currentMemberId() {
    const raw = getSessionRaw();
    return raw && raw.startsWith(MEMBER_PREFIX)
      ? raw.slice(MEMBER_PREFIX.length)
      : null;
  }

  function loadStaffSession(db, staffId) {
    const founder = scalar(
      db,
      "SELECT id FROM staff ORDER BY created_at ASC, id ASC LIMIT 1"
    );
    const r = queryOne(
      db,
      `SELECT s.id, s.username, s.full_name, s.first_name, s.last_name, s.phone,
              s.role_id, r.name AS role_name, s.is_active, s.created_at,
              s.recovery_school_hash, s.recovery_color_hash, r.permissions_json
       FROM staff s JOIN roles r ON r.id = s.role_id WHERE s.id = ?`,
      [staffId]
    );
    if (!r) throw new Error("Compte introuvable");
    return {
      staff: {
        id: r.id,
        username: r.username,
        full_name: r.full_name,
        first_name: r.first_name || "",
        last_name: r.last_name || "",
        phone: r.phone || null,
        role_id: r.role_id,
        role_name: r.role_name || null,
        is_active: Number(r.is_active) !== 0,
        created_at: r.created_at || "",
        has_recovery_hints: Boolean(r.recovery_school_hash && r.recovery_color_hash),
        is_founder: founder === r.id,
      },
      permissions: JSON.parse(r.permissions_json || "[]"),
      account_type: "staff",
      member_id: null,
    };
  }

  function loadMemberSession(db, memberId) {
    const m = queryOne(db, "SELECT * FROM members WHERE id = ?", [memberId]);
    if (!m) throw new Error("Membre introuvable");
    return {
      staff: {
        id: m.id,
        username: m.card_number,
        full_name: composeFullName(m.last_name, m.first_name),
        first_name: m.first_name || "",
        last_name: m.last_name || "",
        phone: m.phone || null,
        role_id: m.member_role_id || "",
        role_name: "Membre",
        is_active: true,
        created_at: m.created_at || "",
        has_recovery_hints: false,
        is_founder: false,
      },
      permissions: [
        "analytics:read",
        "planning:read",
        "cotisations:read",
        "regulations:read",
        "collab:pull",
      ],
      account_type: "member",
      member_id: m.id,
    };
  }

  function mapMemberRow(r) {
    return {
      id: r.id,
      card_number: r.card_number,
      last_name: r.last_name || "",
      first_name: r.first_name || "",
      adhesion_fee: Number(r.adhesion_fee || 0),
      address: r.address || null,
      address_complement: r.address_complement || null,
      postal_code: r.postal_code || null,
      city: r.city || null,
      phone: r.phone || null,
      email: r.email || null,
      bank_transfer_status: r.bank_transfer_status || null,
      status: r.status || "active",
      notes: r.notes || null,
      created_at: r.created_at || "",
      updated_at: r.updated_at || "",
      member_role_id: r.member_role_id || null,
      payment_method: r.payment_method || "cash",
      member_role_name: r.member_role_name || null,
    };
  }

  function readSetting(db, key, fallback) {
    const v = scalar(db, "SELECT value FROM app_settings WHERE key = ?", [key]);
    return v != null ? String(v) : fallback;
  }

  function getSettingsObj(db) {
    const parseJson = (k, def) => {
      try {
        const raw = readSetting(db, k, "");
        return raw ? JSON.parse(raw) : def;
      } catch {
        return def;
      }
    };
    return {
      orgName: readSetting(
        db,
        "org_name",
        "NDIMBELENTÉ: Association Sénégalaise d'Entraide."
      ),
      orgDescription: readSetting(
        db,
        "org_description",
        "Association d'entraide à but non lucratif — gestion des cotisations"
      ),
      orgAddress: readSetting(
        db,
        "org_address",
        "59 rue Fontaine au roi, 75011 PARIS"
      ),
      themeColor: readSetting(db, "theme_color", "#0B7A3E"),
      fontScale: Number(readSetting(db, "font_scale", "1.0")) || 1.0,
      logoPath: readSetting(db, "logo_path", ""),
      currencyUnit: readSetting(db, "currency_unit", "EUR"),
      receiptTemplateA4: readSetting(db, "receipt_template_a4", ""),
      receiptTemplateMini: readSetting(db, "receipt_template_mini", ""),
      receiptMiniWidthMm: Number(readSetting(db, "receipt_mini_width_mm", "80")) || 80,
      receiptMiniAutoCut: readSetting(db, "receipt_mini_auto_cut", "on"),
      receiptEditorModeA4: readSetting(db, "receipt_editor_mode_a4", "template"),
      receiptEditorModeMini: readSetting(db, "receipt_editor_mode_mini", "template"),
      receiptFieldsA4: parseJson("receipt_fields_a4", []),
      receiptFieldsMini: parseJson("receipt_fields_mini", []),
      debtDisplaySign: readSetting(db, "debt_display_sign", "intuitive"),
    };
  }

  const MUTATING_COMMANDS = new Set([
    "create_member",
    "update_member",
    "delete_member",
    "set_period_payment",
    "record_payment",
    "clear_period_payment",
    "update_member_meta",
    "create_staff",
    "update_staff",
    "delete_staff",
    "update_settings",
    "create_period",
    "update_period",
    "delete_period",
    "create_year",
    "update_year",
    "import_excel",
    "create_role",
    "update_role",
    "delete_role",
    "create_member_role",
    "update_member_role",
    "delete_member_role",
    "update_my_profile",
    "change_my_password",
    "create_regulation",
    "update_regulation",
    "delete_regulation",
    "apply_bank_transactions",
  ]);

  // ── Command Router ─────────────────────────────────────────────────────────
  async function invoke(cmd, args = {}) {
    const res = await dispatchCommand(cmd, args);
    if (MUTATING_COMMANDS.has(cmd)) {
      scheduleAutoPush("Synchronisation automatique");
    }
    return res;
  }

  async function dispatchCommand(cmd, args = {}) {
    const db = await getDb();

    switch (cmd) {
      case "needs_setup": {
        const count = Number(scalar(db, "SELECT COUNT(*) FROM staff") || 0);
        return count === 0;
      }

      case "setup_admin": {
        const inp = args.input;
        const role = queryOne(
          db,
          "SELECT id FROM roles WHERE name = 'Commissaire aux comptes' LIMIT 1"
        );
        if (!role) throw new Error("Rôle administrateur introuvable");
        const id = uuid();
        const hash = hashPassword(inp.password);
        const full = composeFullName(inp.last_name, inp.first_name);
        db.run(
          `INSERT INTO staff (id, username, password_hash, full_name, first_name, last_name, phone, role_id, is_active, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?)`,
          [
            id,
            inp.username.trim(),
            hash,
            full,
            inp.first_name.trim(),
            inp.last_name.trim(),
            inp.phone || null,
            role.id,
            nowIso(),
          ]
        );
        await persistDb();
        setSessionRaw(id);
        return loadStaffSession(db, id);
      }

      case "login": {
        const { username, password } = args.input;
        const ident = (username || "").trim();
        const staffRow = queryOne(
          db,
          "SELECT id, password_hash, is_active FROM staff WHERE LOWER(TRIM(username)) = LOWER(TRIM(?))",
          [ident]
        );
        if (staffRow) {
          if (Number(staffRow.is_active) !== 0 && verifyPassword(password, staffRow.password_hash)) {
            setSessionRaw(staffRow.id);
            return loadStaffSession(db, staffRow.id);
          }
          // Fall through to members table when username also exists as a member card number
        }
        const mRow = queryOne(
          db,
          `SELECT id, card_number, password_hash FROM members
           WHERE LOWER(TRIM(card_number)) = LOWER(TRIM(?))
              OR (TRIM(COALESCE(email, '')) != '' AND LOWER(TRIM(email)) = LOWER(TRIM(?)))
           LIMIT 1`,
          [ident, ident]
        );
        if (!mRow) throw new Error("Identifiant ou mot de passe incorrect");
        let hash = mRow.password_hash;
        if (!hash || !String(hash).trim()) {
          hash = hashPassword(`${String(mRow.card_number).trim()}0000`);
          db.run("UPDATE members SET password_hash = ? WHERE id = ?", [hash, mRow.id]);
          await persistDb();
        }
        if (!verifyPassword(password, hash)) {
          throw new Error("Identifiant ou mot de passe incorrect");
        }
        setSessionRaw(`${MEMBER_PREFIX}${mRow.id}`);
        return loadMemberSession(db, mRow.id);
      }

      case "logout": {
        setSessionRaw(null);
        return null;
      }

      case "get_current_session": {
        const raw = getSessionRaw();
        if (!raw) return null;
        try {
          if (raw.startsWith(MEMBER_PREFIX)) {
            return loadMemberSession(db, raw.slice(MEMBER_PREFIX.length));
          }
          return loadStaffSession(db, raw);
        } catch {
          setSessionRaw(null);
          return null;
        }
      }

      case "change_password": {
        const raw = getSessionRaw();
        if (!raw) throw new Error("Non connecté");
        const { current_password, new_password } = args.input;
        if (raw.startsWith(MEMBER_PREFIX)) {
          const mid = raw.slice(MEMBER_PREFIX.length);
          const hash = scalar(db, "SELECT password_hash FROM members WHERE id = ?", [mid]);
          if (!verifyPassword(current_password, hash)) {
            throw new Error("Mot de passe actuel incorrect");
          }
          if (new_password.length < 6) {
            throw new Error("Le nouveau mot de passe doit faire au moins 6 caractères");
          }
          db.run("UPDATE members SET password_hash = ?, updated_at = ? WHERE id = ?", [
            hashPassword(new_password),
            nowIso(),
            mid,
          ]);
          await persistDb();
          return null;
        }
        const hash = scalar(db, "SELECT password_hash FROM staff WHERE id = ?", [raw]);
        if (!verifyPassword(current_password, hash)) {
          throw new Error("Mot de passe actuel incorrect");
        }
        if (new_password.length < 8) {
          throw new Error("Le nouveau mot de passe doit faire au moins 8 caractères");
        }
        db.run("UPDATE staff SET password_hash = ? WHERE id = ?", [
          hashPassword(new_password),
          raw,
        ]);
        await persistDb();
        return null;
      }

      case "update_my_profile": {
        const raw = getSessionRaw();
        if (!raw) throw new Error("Non connecté");
        const inp = args.input;
        if (raw.startsWith(MEMBER_PREFIX)) {
          const mid = raw.slice(MEMBER_PREFIX.length);
          db.run(
            `UPDATE members SET first_name=?, last_name=?, phone=?, email=?, address=?,
             address_complement=?, postal_code=?, city=?, updated_at=? WHERE id=?`,
            [
              inp.first_name.trim(),
              inp.last_name.trim(),
              inp.phone || null,
              inp.email || null,
              inp.address || null,
              inp.address_complement || null,
              inp.postal_code || null,
              inp.city || null,
              nowIso(),
              mid,
            ]
          );
          await persistDb();
          return loadMemberSession(db, mid).staff;
        }
        const full = composeFullName(inp.last_name, inp.first_name);
        db.run(
          "UPDATE staff SET full_name=?, first_name=?, last_name=?, phone=? WHERE id=?",
          [full, inp.first_name.trim(), inp.last_name.trim(), inp.phone || null, raw]
        );
        await persistDb();
        return loadStaffSession(db, raw).staff;
      }

      case "get_recovery_status":
        return { username: args.username || "", has_hints: false };

      case "get_settings":
        return getSettingsObj(db);

      case "update_settings": {
        const s = args.settings;
        const pairs = [
          ["org_name", s.orgName],
          ["org_description", s.orgDescription],
          ["org_address", s.orgAddress],
          ["theme_color", s.themeColor],
          ["font_scale", String(s.fontScale)],
          ["logo_path", s.logoPath || ""],
          ["currency_unit", s.currencyUnit || "EUR"],
          ["receipt_template_a4", s.receiptTemplateA4 || ""],
          ["receipt_template_mini", s.receiptTemplateMini || ""],
          ["receipt_mini_width_mm", String(s.receiptMiniWidthMm || 80)],
          ["receipt_mini_auto_cut", s.receiptMiniAutoCut || "on"],
          ["receipt_editor_mode_a4", s.receiptEditorModeA4 || "template"],
          ["receipt_editor_mode_mini", s.receiptEditorModeMini || "template"],
          ["receipt_fields_a4", JSON.stringify(s.receiptFieldsA4 || [])],
          ["receipt_fields_mini", JSON.stringify(s.receiptFieldsMini || [])],
          ["debt_display_sign", s.debtDisplaySign || "intuitive"],
        ];
        for (const [k, v] of pairs) {
          db.run(
            "INSERT INTO app_settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [k, v]
          );
        }
        await persistDb();
        return getSettingsObj(db);
      }

      case "list_roles":
        return queryAll(db, "SELECT id, name, permissions_json, created_at FROM roles ORDER BY name");

      case "list_staff":
        return queryAll(
          db,
          `SELECT s.id, s.username, s.full_name, s.first_name, s.last_name, s.phone,
                  s.role_id, r.name AS role_name, s.is_active, s.created_at
           FROM staff s LEFT JOIN roles r ON r.id = s.role_id ORDER BY s.created_at`
        ).map((r) => ({
          ...r,
          is_active: Number(r.is_active) !== 0,
          has_recovery_hints: false,
          is_founder: false,
        }));

      case "list_member_roles":
        return queryAll(db, "SELECT id, name, permissions_json, created_at FROM member_roles ORDER BY name");

      case "list_members": {
        const selfMid = currentMemberId();
        const sql = selfMid
          ? `SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id WHERE m.id = ?`
          : `SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id ORDER BY m.last_name, m.first_name`;
        return queryAll(db, sql, selfMid ? [selfMid] : []).map(mapMemberRow);
      }

      case "get_member": {
        const selfMid = currentMemberId();
        if (selfMid && args.id !== selfMid) throw new Error("Accès non autorisé");
        const r = queryOne(
          db,
          "SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id WHERE m.id = ?",
          [args.id]
        );
        if (!r) throw new Error("Membre introuvable");
        return mapMemberRow(r);
      }

      case "search_members": {
        const q = `%${(args.query || "").trim().toLowerCase()}%`;
        const selfMid = currentMemberId();
        const sql = selfMid
          ? `SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id WHERE m.id = ?`
          : `SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id
             WHERE LOWER(m.last_name) LIKE ? OR LOWER(m.first_name) LIKE ? OR LOWER(m.card_number) LIKE ?
             ORDER BY m.last_name, m.first_name`;
        return queryAll(db, sql, selfMid ? [selfMid] : [q, q, q]).map(mapMemberRow);
      }

      case "create_member": {
        const inp = args.input;
        const id = uuid();
        const now = nowIso();
        const card = inp.card_number.trim();
        const rawPw = (inp.password || "").trim() || `${card}0000`;
        const pwHash = hashPassword(rawPw);
        db.run(
          `INSERT INTO members (id, card_number, last_name, first_name, adhesion_fee, address, address_complement,
           postal_code, city, phone, email, bank_transfer_status, status, notes, member_role_id, payment_method, password_hash, created_at, updated_at)
           VALUES (?,?,?,?,?,?,?,?,?,?,?,?,'active',?,?,?,?,?,?)`,
          [
            id,
            card,
            inp.last_name,
            inp.first_name,
            Number(inp.adhesion_fee || 0),
            inp.address || null,
            inp.address_complement || null,
            inp.postal_code || null,
            inp.city || null,
            inp.phone || null,
            inp.email || null,
            inp.bank_transfer_status || null,
            inp.notes || null,
            inp.member_role_id || null,
            inp.payment_method || "cash",
            pwHash,
            now,
            now,
          ]
        );
        await persistDb();
        return invoke("get_member", { id });
      }

      case "update_member": {
        const inp = args.input;
        db.run(
          `UPDATE members SET card_number=?, last_name=?, first_name=?, adhesion_fee=?, address=?, address_complement=?,
           postal_code=?, city=?, phone=?, email=?, bank_transfer_status=?, status=?, notes=?, member_role_id=?, payment_method=?, updated_at=? WHERE id=?`,
          [
            inp.card_number.trim(),
            inp.last_name,
            inp.first_name,
            Number(inp.adhesion_fee || 0),
            inp.address || null,
            inp.address_complement || null,
            inp.postal_code || null,
            inp.city || null,
            inp.phone || null,
            inp.email || null,
            inp.bank_transfer_status || null,
            inp.status || "active",
            inp.notes || null,
            inp.member_role_id || null,
            inp.payment_method || "cash",
            nowIso(),
            inp.id,
          ]
        );
        if ((inp.password || "").trim()) {
          db.run("UPDATE members SET password_hash = ? WHERE id = ?", [
            hashPassword(inp.password.trim()),
            inp.id,
          ]);
        }
        await persistDb();
        return invoke("get_member", { id: inp.id });
      }

      case "list_years":
        return queryAll(
          db,
          "SELECT id, year, monthly_amount, sheet_label FROM contribution_years ORDER BY year DESC"
        );

      case "ensure_year": {
        const yid = ensureYearSync(db, args.year);
        await persistDb();
        return queryOne(
          db,
          "SELECT id, year, monthly_amount, sheet_label FROM contribution_years WHERE id = ?",
          [yid]
        );
      }

      case "recalculate_all_members":
        return 0;

      case "list_planning": {
        const yid = ensureYearSync(db, args.year);
        return queryAll(
          db,
          `SELECT p.id, y.year AS year, p.period_month, p.label, p.meeting_date,
                  p.collect_start, p.collect_end, COALESCE(p.sort_order, p.period_month) AS sort_order,
                  p.label_color
           FROM contribution_periods p
           JOIN contribution_years y ON y.id = p.year_id
           WHERE p.year_id = ?
           ORDER BY p.period_month ASC`,
          [yid]
        ).map((r) => ({
          id: r.id,
          year: Number(r.year || args.year),
          period_month: Number(r.period_month),
          label: r.label || "",
          meeting_date: r.meeting_date || null,
          collect_start: r.collect_start || null,
          collect_end: r.collect_end || null,
          sort_order: Number(r.sort_order ?? r.period_month ?? 0),
          label_color: r.label_color || null,
        }));
      }

      case "get_year_grid": {
        const yid = ensureYearSync(db, args.year);
        const yearRow = queryOne(
          db,
          "SELECT id, year, monthly_amount, sheet_label FROM contribution_years WHERE id = ?",
          [yid]
        );
        const periods = queryAll(
          db,
          "SELECT id, year_id, period_month, label, meeting_date, collect_start, collect_end, sort_order, label_color FROM contribution_periods WHERE year_id = ? ORDER BY period_month",
          [yid]
        );
        const selfMid = currentMemberId();
        const members = queryAll(
          db,
          selfMid
            ? "SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id WHERE m.id = ?"
            : "SELECT m.*, mr.name AS member_role_name FROM members m LEFT JOIN member_roles mr ON mr.id = m.member_role_id ORDER BY m.last_name, m.first_name",
          selfMid ? [selfMid] : []
        ).map(mapMemberRow);

        const base = periodDueBase(yearRow.monthly_amount);
        const prevYearRow = queryOne(
          db,
          "SELECT id FROM contribution_years WHERE year = ?",
          [Number(yearRow.year) - 1]
        );
        const prevYearId = prevYearRow ? prevYearRow.id : null;
        let dbMutated = false;

        const rows = members.map((member) => {
          let carriedPrior = 0;
          if (prevYearId) {
            const lastPrev = queryOne(
              db,
              `SELECT e.amount_due, e.amount_paid
               FROM contribution_periods p
               JOIN member_period_entries e ON e.period_id = p.id AND e.member_id = ?
               WHERE p.year_id = ?
               ORDER BY p.period_month DESC
               LIMIT 1`,
              [member.id, prevYearId]
            );
            if (lastPrev) {
              carriedPrior = Number(lastPrev.amount_due || 0) - Number(lastPrev.amount_paid || 0);
            } else {
              const pm = queryOne(
                db,
                "SELECT december_debt FROM member_year_meta WHERE member_id = ? AND year_id = ?",
                [member.id, prevYearId]
              );
              if (pm) carriedPrior = Number(pm.december_debt || 0);
            }
          }

          let meta = queryOne(
            db,
            "SELECT prior_december_debt, ristourne, total_paid, december_debt FROM member_year_meta WHERE member_id = ? AND year_id = ?",
            [member.id, yid]
          );

          let periodCells = periods.map((p) => {
            const e = queryOne(
              db,
              "SELECT id, amount_due, amount_paid, note FROM member_period_entries WHERE member_id = ? AND period_id = ?",
              [member.id, p.id]
            );
            return {
              hasEntry: Boolean(e),
              period_id: p.id,
              period_month: p.period_month,
              label: p.label,
              amount_due: e ? Number(e.amount_due || 0) : base,
              amount_paid: e && e.amount_paid != null ? Number(e.amount_paid) : null,
              note: e ? e.note || null : null,
            };
          });

          const total_paid = periodCells.reduce(
            (sum, c) => sum + (c.amount_paid != null ? Number(c.amount_paid) : 0),
            0
          );
          let prior = meta ? Number(meta.prior_december_debt || 0) : carriedPrior;
          const rist = meta ? Number(meta.ristourne || 0) : 0;
          const missingEntries = periodCells.some((c) => !c.hasEntry);

          // Auto-carry prior year balance when initializing a new year (or 0 prior with 0 payments)
          if (
            !meta ||
            missingEntries ||
            (Math.abs(prior) < 0.001 && Math.abs(carriedPrior) > 0.001 && total_paid < 0.001)
          ) {
            if (!meta || (Math.abs(prior) < 0.001 && Math.abs(carriedPrior) > 0.001 && total_paid < 0.001)) {
              prior = carriedPrior;
            }
            let running = prior - rist;
            periodCells = periodCells.map((c) => {
              running += base;
              const due = running;
              running -= c.amount_paid != null ? Number(c.amount_paid) : 0;
              if (c.hasEntry) {
                db.run(
                  "UPDATE member_period_entries SET amount_due = ? WHERE member_id = ? AND period_id = ?",
                  [due, member.id, c.period_id]
                );
              } else {
                db.run(
                  "INSERT OR IGNORE INTO member_period_entries (id, member_id, period_id, amount_due, amount_paid, note) VALUES (?, ?, ?, ?, NULL, NULL)",
                  [uuid(), member.id, c.period_id, due]
                );
              }
              return { ...c, amount_due: due };
            });
            const endBal =
              periodCells.length > 0
                ? Number(periodCells[periodCells.length - 1].amount_due || 0) -
                  Number(periodCells[periodCells.length - 1].amount_paid || 0)
                : prior - rist;
            if (!meta) {
              db.run(
                "INSERT OR IGNORE INTO member_year_meta (id, member_id, year_id, prior_december_debt, ristourne, total_paid, december_debt) VALUES (?, ?, ?, ?, 0, ?, ?)",
                [uuid(), member.id, yid, prior, total_paid, Math.max(0, endBal)]
              );
            } else {
              db.run(
                "UPDATE member_year_meta SET prior_december_debt = ?, total_paid = ?, december_debt = ? WHERE member_id = ? AND year_id = ?",
                [prior, total_paid, Math.max(0, endBal), member.id, yid]
              );
            }
            dbMutated = true;
          }

          const cleanCells = periodCells.map(({ hasEntry: _h, ...rest }) => rest);
          // Match Rust cotisation_engine.rs: Year-end DETTE = last_due - last_paid (respects custom debt cells)
          const lastCell = cleanCells.length > 0 ? cleanCells[cleanCells.length - 1] : null;
          const balance = lastCell
            ? Number(lastCell.amount_due || 0) - Number(lastCell.amount_paid || 0)
            : prior - rist;
          return {
            member,
            prior_december_debt: prior,
            ristourne: rist,
            periods: cleanCells,
            total_paid,
            december_debt: Math.max(0, balance),
            balance,
          };
        });
        if (dbMutated) await persistDb();
        return { year: yearRow, periods, rows };
      }

      case "get_overview_stats": {
        const startY = Math.min(args.year, args.endYear ?? args.year);
        const endY = Math.max(args.year, args.endYear ?? args.year);
        const multiYear = endY > startY;
        const selfMid = currentMemberId();
        let memberFilter = (args.memberId || "").trim() || null;
        if (selfMid && memberFilter && memberFilter !== selfMid) {
          memberFilter = selfMid;
        }
        const months = (args.periodMonths || []).filter((m) => m >= 1 && m <= 12);
        const monthScope = months.length > 0;
        const cohort = (args.statusFilter || "").trim().toLowerCase();

        const yearRows = queryAll(
          db,
          "SELECT id, year, monthly_amount FROM contribution_years WHERE year >= ? AND year <= ? ORDER BY year ASC",
          [startY, endY]
        );
        if (!yearRows.length) throw new Error(`Année ${startY} introuvable`);

        const allYears = yearRows.map((yr) => ({
          ...yr,
          base: periodDueBase(yr.monthly_amount),
          periods: queryAll(
            db,
            "SELECT id, period_month, label FROM contribution_periods WHERE year_id = ? ORDER BY period_month",
            [yr.id]
          ),
        }));

        const members = queryAll(
          db,
          memberFilter
            ? "SELECT id, status FROM members WHERE id = ?"
            : "SELECT id, status FROM members ORDER BY last_name, first_name",
          memberFilter ? [memberFilter] : []
        );

        const snaps = members.map((m) => {
          let firstPrior = 0;
          let sumPaid = 0;
          let sumPaidP = 0;
          let sumTotalP = 0;
          let lastBal = 0;
          allYears.forEach((yp, idx) => {
            const meta = queryOne(
              db,
              "SELECT COALESCE(prior_december_debt,0) AS prior, COALESCE(total_paid,0) AS paid, COALESCE(ristourne,0) AS rist FROM member_year_meta WHERE member_id = ? AND year_id = ?",
              [m.id, yp.id]
            ) || { prior: 0, paid: 0, rist: 0 };
            if (idx === 0) firstPrior = Number(meta.prior);
            const entries = queryAll(
              db,
              `SELECT p.period_month, COALESCE(e.amount_due, 0) AS due, COALESCE(e.amount_paid, 0) AS paid
               FROM contribution_periods p
               LEFT JOIN member_period_entries e ON e.period_id = p.id AND e.member_id = ?
               WHERE p.year_id = ? ORDER BY p.period_month`,
              [m.id, yp.id]
            );
            const scoped = monthScope
              ? entries.filter((e) => months.includes(e.period_month))
              : entries;
            const paidY = scoped.reduce((a, b) => a + Number(b.paid), 0);
            const paidP = scoped.filter((e) => Number(e.paid) > 0.001).length;
            const totalP = scoped.length;
            const lastE = entries.length > 0 ? entries[entries.length - 1] : null;
            const bal = lastE
              ? Number(lastE.due) - Number(lastE.paid)
              : Number(meta.prior) - Number(meta.rist);
            sumPaid += paidY;
            sumPaidP += paidP;
            sumTotalP += totalP;
            lastBal = bal;
          });
          return {
            id: m.id,
            status: m.status || "active",
            prior: firstPrior,
            paid: sumPaid,
            paid_periods: sumPaidP,
            total_periods: sumTotalP,
            balance: lastBal,
          };
        });

        const matchCohort = (s) => {
          if (["paid", "solde", "soldes", "paid_year"].includes(cohort))
            return s.total_periods > 0 && s.paid_periods >= s.total_periods;
          if (["unfulfilled", "non_solde", "nonsolde", "unpaid"].includes(cohort))
            return s.total_periods > 0 && s.paid_periods < s.total_periods;
          if (["debt", "dette", "with_debt"].includes(cohort)) return s.balance > 0.001;
          if (["surplus", "avec_surplus", "with_surplus"].includes(cohort))
            return s.balance < -0.001;
          return true;
        };

        const selected = snaps.filter(matchCohort);
        const selIds = new Set(selected.map((s) => s.id));
        const by_period = [];
        let balRun = selected.reduce((a, s) => a + s.prior, 0);
        let paidRun = 0;
        const debt_vs_paid = [];

        for (const yp of allYears) {
          const shortYr = String(yp.year % 100).padStart(2, "0");
          for (const p of yp.periods) {
            if (monthScope && !months.includes(p.period_month)) continue;
            const label = multiYear ? `${p.label} ${shortYr}` : p.label;
            let paidSum = 0;
            if (selIds.size > 0) {
              const ents = queryAll(
                db,
                "SELECT member_id, COALESCE(amount_paid, 0) AS paid FROM member_period_entries WHERE period_id = ?",
                [p.id]
              );
              for (const e of ents) {
                if (selIds.has(e.member_id)) paidSum += Number(e.paid);
              }
            }
            const dueSum = selIds.size * yp.base;
            by_period.push({
              period_month: p.period_month,
              label,
              total_due: dueSum,
              total_paid: paidSum,
              unpaid: Math.max(0, dueSum - paidSum),
            });
            balRun += dueSum - paidSum;
            paidRun += paidSum;
            debt_vs_paid.push({
              label,
              debt_cumulative: balRun,
              paid_cumulative: paidRun,
            });
          }
        }

        const fullyPaid = selected.filter(
          (s) => s.total_periods > 0 && s.paid_periods >= s.total_periods
        ).length;
        const unpaidCnt = selected.filter(
          (s) => s.total_periods > 0 && s.paid_periods === 0
        ).length;
        const withEntries = selected.filter((s) => s.total_periods > 0).length;
        const partial = Math.max(0, withEntries - fullyPaid - unpaidCnt);
        const totalDebt = selected.reduce((a, s) => a + Math.max(0, s.balance), 0);

        return {
          year: startY,
          end_year: endY,
          member_count: selected.length,
          active_count: selected.filter((s) => s.status === "active").length,
          demissionnaire_count: selected.filter((s) => s.status === "demissionnaire").length,
          exclu_count: selected.filter((s) => s.status === "exclu").length,
          total_paid: selected.reduce((a, s) => a + s.paid, 0),
          total_due: by_period.reduce((a, p) => a + p.total_due, 0),
          total_debt: totalDebt,
          total_surplus: selected.reduce((a, s) => a + Math.max(0, -s.balance), 0),
          total_unpaid: totalDebt,
          by_period,
          payment_status_pie: [
            { label: monthScope ? "Payé" : "Soldé", count: fullyPaid },
            { label: "Partiel", count: partial },
            { label: "Impayé", count: unpaidCnt },
          ],
          debt_vs_paid,
          paid_year_count: snaps.filter(
            (s) => s.total_periods > 0 && s.paid_periods >= s.total_periods
          ).length,
          unfulfilled_count: snaps.filter(
            (s) => s.total_periods > 0 && s.paid_periods < s.total_periods
          ).length,
          with_debt_count: snaps.filter((s) => s.balance > 0.001).length,
          with_surplus_count: snaps.filter((s) => s.balance < -0.001).length,
          period_months: months,
          period_month: months.length === 1 ? months[0] : null,
        };
      }

      case "collab_get_default_uri": {
        const cfg = window.__NDIMBELENTE_FIREBASE_CONFIG__;
        return cfg ? `firestore://${cfg.projectId}` : "firestore://dimbelente";
      }

      case "collab_probe": {
        const fb = await initFirebase();
        const head = await fetchFirestoreHead(fb);
        const count = Number(head?.commitCount || 0);
        return {
          ok: Boolean(fb),
          hasHead: Boolean(head?.headCommitId),
          headCommitId: head?.headCommitId || null,
          commitCount: count,
          message: head?.headCommitId
            ? `${count} version(s) disponible(s) sur Firebase Firestore (temps réel actif).`
            : "Connecté à Firebase Firestore — prêt pour la synchronisation.",
        };
      }

      case "collab_connect": {
        const fb = await initFirebase();
        const head = await fetchFirestoreHead(fb);
        if (head?.headCommitId) {
          const remote = await fetchFirestoreCommitSnapshot(fb, head.headCommitId);
          if (remote) {
            await applyRemoteSnapshotBytes(remote, head.headCommitId);
          }
        }
        if (fb) startRealtimeFirestoreSync(fb);

        let session = null;
        if (args.username && args.password) {
          session = await invoke("login", {
            input: { username: args.username, password: args.password },
          });
        }
        const status = await invoke("collab_status");
        return {
          needsRemoteLogin: Boolean(head?.headCommitId) && !session,
          status,
          session,
        };
      }

      case "collab_disconnect":
        return null;

      case "collab_status": {
        const isMember = Boolean(currentMemberId());
        const fb = await initFirebase();
        const head = remoteHeadMeta || (await fetchFirestoreHead(fb));
        const cfg = window.__NDIMBELENTE_FIREBASE_CONFIG__;
        const projectId = cfg?.projectId || "dimbelente";
        const localId = localStorage.getItem("ndimbelente.web.lastCommit") || head?.headCommitId || null;
        const remoteId = head?.headCommitId || null;
        const remoteAhead = remoteId && localId && remoteId !== localId ? 1 : 0;
        return {
          connected: Boolean(fb),
          uriMasked: `Firebase Firestore (${projectId})`,
          defaultUriMasked: `Firebase Firestore (${projectId})`,
          hasDefaultUri: Boolean(fb),
          lastCommitId: localId,
          dirty: localDirty,
          keepCommits: Number(head?.keepCommits || 50),
          remoteCommitCount: Number(head?.commitCount || 0),
          remoteHeadId: remoteId,
          pendingRemotePush: remoteAhead > 0,
          canPush: !isMember,
          pushRoleIds: head?.pushRoleIds || [],
          pushStaffIds: head?.pushStaffIds || [],
          rootStaffId: null,
          localChangeCount,
          remoteAheadCount: remoteAhead,
        };
      }

      case "collab_list_commits": {
        const fb = await initFirebase();
        if (!fb) return [];
        try {
          const head = remoteHeadMeta || (await fetchFirestoreHead(fb));
          const q = fb.fsMod.query(
            fb.fsMod.collection(fb.db, "collab_commits"),
            fb.fsMod.orderBy("createdAt", "desc"),
            fb.fsMod.limit(50)
          );
          const snap = await fb.fsMod.getDocs(q);
          return snap.docs.map((d, idx) => {
            const data = d.data();
            const id = data.id || d.id;
            return {
              id,
              message: data.message || "",
              authorName: data.authorName || null,
              authorStaffId: data.authorStaffId || null,
              createdAt: data.createdAt || "",
              parentId: data.parentId || null,
              isHead: head?.headCommitId ? id === head.headCommitId : idx === 0,
            };
          });
        } catch (e) {
          console.warn("[web-bridge] collab_list_commits error:", e);
          return [];
        }
      }

      case "collab_list_activities":
        return queryAll(
          db,
          "SELECT id, created_at AS createdAt, staff_id AS staffId, staff_name AS staffName, area, action, summary FROM activity_log ORDER BY created_at DESC LIMIT ?",
          [args.limit || 200]
        );

      case "collab_pull": {
        const fb = await initFirebase();
        const head = await fetchFirestoreHead(fb);
        if (!head?.headCommitId) {
          throw new Error("Aucune version distante trouvée dans Firebase Firestore.");
        }
        const rawBytes = await fetchFirestoreCommitSnapshot(fb, head.headCommitId);
        if (!rawBytes) {
          throw new Error("Impossible de télécharger la version distante.");
        }
        await applyRemoteSnapshotBytes(rawBytes, head.headCommitId);
        return invoke("collab_status");
      }

      case "collab_push": {
        return pushFirestoreCommit(args.message || "Synchronisation manuelle (Web)");
      }

      case "collab_rollback": {
        const fb = await initFirebase();
        const commitId = args.commitId || args.commit_id;
        if (!commitId) throw new Error("Identifiant de version manquant.");
        const rawBytes = await fetchFirestoreCommitSnapshot(fb, commitId);
        if (!rawBytes) throw new Error("Version introuvable dans Firestore.");
        await applyRemoteSnapshotBytes(rawBytes, commitId);
        return invoke("collab_status");
      }

      case "collab_save_settings": {
        const fb = await initFirebase();
        if (!fb) throw new Error("Firebase non configuré");
        const headRef = fb.fsMod.doc(fb.db, "collab_meta", "head");
        const keep = Number(args.keepCommits ?? args.keep_commits ?? 50);
        const pushRoles = args.pushRoleIds ?? args.push_role_ids ?? [];
        const pushStaff = args.pushStaffIds ?? args.push_staff_ids ?? [];
        await fb.fsMod.runTransaction(fb.db, async (tx) => {
          const snap = await tx.get(headRef);
          const cur = snap.exists() ? snap.data() : {
            headCommitId: "",
            commitCount: 0,
            updatedAt: new Date().toISOString(),
          };
          tx.set(headRef, {
            ...cur,
            keepCommits: keep,
            pushRoleIds: pushRoles,
            pushStaffIds: pushStaff,
          });
        });
        remoteHeadMeta = {
          ...(remoteHeadMeta || {}),
          keepCommits: keep,
          pushRoleIds: pushRoles,
          pushStaffIds: pushStaff,
        };
        return invoke("collab_status");
      }

      case "list_regulations": {
        const isMember = Boolean(currentMemberId());
        const sql = isMember
          ? "SELECT id, title, category, content_html AS contentHtml, version, is_published AS isPublished, updated_by AS updatedBy, created_at AS createdAt, updated_at AS updatedAt FROM regulations WHERE is_published = 1 ORDER BY updated_at DESC"
          : "SELECT id, title, category, content_html AS contentHtml, version, is_published AS isPublished, updated_by AS updatedBy, created_at AS createdAt, updated_at AS updatedAt FROM regulations ORDER BY updated_at DESC";
        return queryAll(db, sql).map((r) => ({
          ...r,
          isPublished: Number(r.isPublished) !== 0,
          updatedBy: r.updatedBy || null,
        }));
      }

      case "create_regulation": {
        if (currentMemberId()) {
          throw new Error("Action réservée au personnel autorisé.");
        }
        const inp = args.input || {};
        const title = String(inp.title || "").trim();
        if (!title) throw new Error("Le titre du règlement est obligatoire.");
        const category = String(inp.category || "").trim() || "Règlement intérieur";
        const version = String(inp.version || "").trim() || "1.0";
        const contentHtml = String(inp.contentHtml || inp.content_html || "");
        const isPublished = inp.isPublished !== false && inp.is_published !== false;
        const id = uuid();
        const now = new Date().toISOString();
        const sid = getSessionRaw();
        const sRow = sid ? queryOne(db, "SELECT full_name FROM staff WHERE id = ?", [sid]) : null;
        const author = sRow?.full_name || null;
        db.run(
          "INSERT INTO regulations (id, title, category, content_html, version, is_published, updated_by, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
          [id, title, category, contentHtml, version, isPublished ? 1 : 0, author, now, now]
        );
        await persistDb();
        return {
          id,
          title,
          category,
          contentHtml,
          version,
          isPublished,
          updatedBy: author,
          createdAt: now,
          updatedAt: now,
        };
      }

      case "update_regulation": {
        if (currentMemberId()) {
          throw new Error("Action réservée au personnel autorisé.");
        }
        const id = args.id;
        const inp = args.input || {};
        const title = String(inp.title || "").trim();
        if (!title) throw new Error("Le titre du règlement est obligatoire.");
        const category = String(inp.category || "").trim() || "Règlement intérieur";
        const version = String(inp.version || "").trim() || "1.0";
        const contentHtml = String(inp.contentHtml || inp.content_html || "");
        const isPublished = inp.isPublished !== false && inp.is_published !== false;
        const now = new Date().toISOString();
        const sid = getSessionRaw();
        const sRow = sid ? queryOne(db, "SELECT full_name FROM staff WHERE id = ?", [sid]) : null;
        const author = sRow?.full_name || null;
        db.run(
          "UPDATE regulations SET title = ?, category = ?, content_html = ?, version = ?, is_published = ?, updated_by = ?, updated_at = ? WHERE id = ?",
          [title, category, contentHtml, version, isPublished ? 1 : 0, author, now, id]
        );
        await persistDb();
        const row = queryOne(
          db,
          "SELECT id, title, category, content_html AS contentHtml, version, is_published AS isPublished, updated_by AS updatedBy, created_at AS createdAt, updated_at AS updatedAt FROM regulations WHERE id = ?",
          [id]
        );
        if (!row) throw new Error("Règlement introuvable.");
        return { ...row, isPublished: Number(row.isPublished) !== 0, updatedBy: row.updatedBy || null };
      }

      case "delete_regulation": {
        if (currentMemberId()) {
          throw new Error("Action réservée au personnel autorisé.");
        }
        db.run("DELETE FROM regulations WHERE id = ?", [args.id]);
        await persistDb();
        return null;
      }

      case "export_regulation_pdf": {
        const row = queryOne(
          db,
          "SELECT id, title, category, content_html AS contentHtml, version, updated_at AS updatedAt FROM regulations WHERE id = ?",
          [args.id]
        );
        if (!row) throw new Error("Règlement introuvable.");
        const settings = getSettingsObj(db);
        const esc = (s) =>
          String(s ?? "")
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;");
        const docHtml = `<!doctype html><html lang="fr"><head><meta charset="utf-8"/><title>${esc(
          row.title
        )}</title><style>
          @page { size: A4 portrait; margin: 18mm; }
          body { font-family: "Segoe UI", Arial, sans-serif; color: #111827; line-height: 1.55; font-size: 11pt; }
          .doc-header { border-bottom: 2px solid #0B7A3E; padding-bottom: 10px; margin-bottom: 18px; }
          .org { font-size: 10pt; font-weight: 700; color: #0B7A3E; text-transform: uppercase; letter-spacing: 0.04em; }
          h1.doc-title { margin: 6px 0 4px; font-size: 20pt; }
          .meta { font-size: 9pt; color: #6b7280; }
          .doc-body h1 { font-size: 16pt; margin: 16px 0 8px; }
          .doc-body h2 { font-size: 13.5pt; margin: 14px 0 6px; }
          .doc-body h3 { font-size: 11.5pt; margin: 12px 0 4px; }
          .doc-body p { margin: 0 0 8px; }
          .doc-body ul, .doc-body ol { margin: 0 0 10px 22px; }
          .doc-body li { margin-bottom: 4px; }
        </style></head><body>
          <div class="doc-header">
            <div class="org">${esc(settings.orgName)}</div>
            <h1 class="doc-title">${esc(row.title)}</h1>
            <div class="meta">${esc(row.category)} · Version ${esc(row.version)} · Mis à jour le ${esc(
          String(row.updatedAt || "").slice(0, 10)
        )}</div>
          </div>
          <div class="doc-body">${row.contentHtml || ""}</div>
        </body></html>`;

        document.getElementById("ndimbelente-reg-pdf-frame")?.remove();
        const iframe = document.createElement("iframe");
        iframe.id = "ndimbelente-reg-pdf-frame";
        iframe.style.position = "fixed";
        iframe.style.left = "-9999px";
        iframe.style.top = "0";
        iframe.style.width = "210mm";
        iframe.style.height = "100vh";
        iframe.style.border = "0";
        document.body.appendChild(iframe);
        const doc = iframe.contentDocument || iframe.contentWindow.document;
        doc.open();
        doc.write(docHtml);
        doc.close();
        iframe.contentWindow?.addEventListener("afterprint", () => iframe.remove(), { once: true });
        setTimeout(() => {
          iframe.contentWindow?.focus();
          iframe.contentWindow?.print();
        }, 120);
        return "Impression / Enregistrement PDF ouvert dans le navigateur.";
      }

      case "pick_excel_file": {
        return await new Promise((resolve) => {
          const inp = document.createElement("input");
          inp.type = "file";
          inp.accept = ".xls,.xlsx,.xlsm,.ods,.csv";
          inp.onchange = async () => {
            const file = inp.files?.[0];
            if (!file) return resolve(null);
            const buf = new Uint8Array(await file.arrayBuffer());
            window.__NDIMBELENTE_PICKED_FILES__ = window.__NDIMBELENTE_PICKED_FILES__ || new Map();
            const key = `web-file://${file.name}`;
            window.__NDIMBELENTE_PICKED_FILES__.set(key, { name: file.name, bytes: buf });
            resolve(key);
          };
          inp.oncancel = () => resolve(null);
          inp.click();
        });
      }

      case "get_ai_decision_config": {
        const cfg = window.__NDIMBELENTE_AI_CONFIG__ || {};
        const configured = Boolean(cfg.apiKey && String(cfg.apiKey).trim());
        return {
          configured,
          healthy: null,
          latencyMs: null,
          message: configured
            ? "Service IA configuré et prêt."
            : "Service IA non configuré (mode règles locales actif).",
        };
      }

      case "check_ai_decision_health": {
        const cfg = window.__NDIMBELENTE_AI_CONFIG__ || {};
        const key = String(cfg.apiKey || "").trim();
        if (!key) {
          return {
            configured: false,
            healthy: false,
            latencyMs: null,
            message: "Service IA non configuré (mode règles locales uniquement).",
          };
        }
        const t0 = performance.now();
        // 1. Try local/same-origin proxy first (avoids browser CORS restrictions)
        try {
          const proxyRes = await fetch("/api/ai-proxy", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ health: true }),
          });
          if (proxyRes.ok && proxyRes.headers.get("content-type")?.includes("application/json")) {
            const data = await proxyRes.json();
            const ms = data.latencyMs ?? Math.round(performance.now() - t0);
            return {
              configured: true,
              healthy: Boolean(data.ok),
              latencyMs: ms,
              message: data.ok
                ? `Service IA opérationnel (${ms} ms).`
                : `Service IA inaccessible (HTTP ${data.status || "erreur"}).`,
            };
          }
        } catch {
          // No same-origin proxy on static hosting; fall through to direct fetch
        }

        // 2. Direct browser check (works for CORS-enabled providers like Gemini)
        const provider = String(cfg.provider || "typesafe").toLowerCase();
        const model = String(cfg.model || "jev-latest");
        const base = String(cfg.baseUrl || "").replace(/\/+$/, "");
        try {
          let res;
          if (provider === "typesafe") {
            const url = `${base || "https://api.typesafe.ai"}/v1/systemone`;
            res = await fetch(url, {
              method: "POST",
              headers: {
                "Content-Type": "application/json",
                Authorization: `Bearer ${key}`,
              },
              body: JSON.stringify({
                model,
                state: "Health check ping",
                questions: {
                  ok: {
                    type: "choice",
                    instructions: "Is this a health check ping?",
                    criteria: { yes: "Health check ping", no: "Other" },
                  },
                },
              }),
            });
          } else if (provider === "gemini") {
            const m = model || "gemini-2.0-flash";
            const url = `${base || "https://generativelanguage.googleapis.com"}/v1beta/models/${m}?key=${encodeURIComponent(key)}`;
            res = await fetch(url);
          } else {
            const url = `${base || "https://api.openai.com/v1"}/models`;
            res = await fetch(url, { headers: { Authorization: `Bearer ${key}` } });
          }
          const ms = Math.round(performance.now() - t0);
          return {
            configured: true,
            healthy: res.ok,
            latencyMs: ms,
            message: res.ok
              ? `Service IA opérationnel (${ms} ms).`
              : `Service IA inaccessible (HTTP ${res.status}).`,
          };
        } catch {
          const ms = Math.round(performance.now() - t0);
          return {
            configured: true,
            healthy: false,
            latencyMs: ms,
            message: "Clé configurée — CORS bloqué dans le navigateur (opérationnel sur Desktop).",
          };
        }
      }

      case "preview_bank_statement": {
        const picked = window.__NDIMBELENTE_PICKED_FILES__?.get(args.path);
        if (!picked) {
          throw new Error("Cliquez sur « Parcourir… » pour sélectionner votre fichier relevé bancaire (.xls/.xlsx).");
        }
        if (!window.XLSX) {
          await new Promise((resolve, reject) => {
            const s = document.createElement("script");
            s.src = "https://cdn.sheetjs.com/xlsx-0.20.3/package/dist/xlsx.full.min.js";
            s.onload = () => resolve();
            s.onerror = () => reject(new Error("Impossible de charger le lecteur Excel (SheetJS)."));
            document.head.appendChild(s);
          });
        }
        const wb = window.XLSX.read(picked.bytes, { type: "array", cellDates: true });
        const sheets = wb.SheetNames || [];
        if (!sheets.length) throw new Error("Le classeur ne contient aucune feuille.");
        const selectedSheet =
          args.sheet && sheets.includes(args.sheet) ? args.sheet : sheets[0];
        const ws = wb.Sheets[selectedSheet];
        const allRows = window.XLSX.utils.sheet_to_json(ws, { header: 1, raw: true, defval: "" });

        const normH = (s) =>
          String(s ?? "")
            .normalize("NFD")
            .replace(/[\u0300-\u036f]/g, "")
            .toUpperCase()
            .replace(/[^A-Z0-9\s]/g, " ")
            .replace(/\s+/g, " ")
            .trim();

        let headerRowIndex = 0;
        let colDate = null, colLc = null, colType = null, colLo = null, colVal = null, colMt = null;
        for (let r = 0; r < Math.min(20, allRows.length); r++) {
          const row = allRows[r] || [];
          let d = null, lc = null, tp = null, lo = null, vl = null, mt = null;
          for (let c = 0; c < row.length; c++) {
            const h = normH(row[c]);
            if (!h) continue;
            if (h.includes("DATE") && (h.includes("OPER") || d === null)) d = c;
            else if (h.includes("LIBELLE") && h.includes("COURT")) lc = c;
            else if (h.includes("TYPE") && h.includes("OPER")) tp = c;
            else if (h.includes("LIBELLE") && (h.includes("OPER") || lo === null)) lo = c;
            else if (h.includes("VALEUR")) vl = c;
            else if (h.includes("MONTANT") || h.includes("DEBIT") || h.includes("CREDIT")) mt = c;
          }
          const score = [d, lc, tp, lo, vl, mt].filter((x) => x !== null).length;
          if (score >= 3 && lo !== null && mt !== null) {
            headerRowIndex = r;
            colDate = d; colLc = lc; colType = tp; colLo = lo; colVal = vl; colMt = mt;
            break;
          }
        }
        const cD = colDate ?? 0, cLc = colLc ?? 1, cTp = colType ?? 2, cLo = colLo ?? 3, cVl = colVal ?? 4, cMt = colMt ?? 5;

        const fmtDate = (v) => {
          if (v instanceof Date && !isNaN(v.getTime())) {
            const dd = String(v.getDate()).padStart(2, "0");
            const mm = String(v.getMonth() + 1).padStart(2, "0");
            const yyyy = v.getFullYear();
            return { text: `${dd}/${mm}/${yyyy}`, month: v.getMonth() + 1, year: yyyy };
          }
          const s = String(v ?? "").trim();
          const m = s.match(/^(\d{1,2})[\/\-](\d{1,2})[\/\-](\d{2,4})/);
          if (m) {
            const d = Number(m[1]), mo = Number(m[2]), yRaw = Number(m[3]);
            const y = yRaw < 100 ? 2000 + yRaw : yRaw;
            return {
              text: `${String(d).padStart(2, "0")}/${String(mo).padStart(2, "0")}/${y}`,
              month: mo,
              year: y,
            };
          }
          return { text: s, month: 1, year: null };
        };

        const parseAmt = (v) => {
          if (typeof v === "number") return v;
          const n = Number(String(v ?? "").replace(/\u00A0|\s|€/g, "").replace(",", "."));
          return Number.isFinite(n) ? n : 0;
        };

        const transactions = [];
        const yearCounts = new Map();
        let totalCredit = 0;
        for (let r = headerRowIndex + 1; r < allRows.length; r++) {
          const row = allRows[r] || [];
          const dInfo = fmtDate(row[cD]);
          const libCourt = String(row[cLc] ?? "").trim();
          const typeOp = String(row[cTp] ?? "").trim();
          const libOp = String(row[cLo] ?? "").trim();
          const valInfo = fmtDate(row[cVl]);
          const montant = parseAmt(row[cMt]);
          if (!dInfo.text && !libOp && Math.abs(montant) < 1e-6) continue;
          if (dInfo.year) yearCounts.set(dInfo.year, (yearCounts.get(dInfo.year) || 0) + 1);
          if (montant > 0) totalCredit += montant;
          transactions.push({
            rowIndex: r + 1,
            dateOperation: dInfo.text,
            month: dInfo.month,
            year: dInfo.year,
            libelleCourt: libCourt,
            typeOperation: typeOp,
            libelleOperation: libOp,
            valeur: valInfo.text,
            montant,
          });
        }
        let detectedYear = null;
        let maxCnt = 0;
        for (const [y, cnt] of yearCounts.entries()) {
          if (cnt > maxCnt) { maxCnt = cnt; detectedYear = y; }
        }
        return {
          fileName: picked.name,
          sheets,
          selectedSheet,
          headerRowIndex,
          detectedYear,
          totalRows: transactions.length,
          totalCredit,
          transactions,
        };
      }

      case "analyze_bank_transactions": {
        if (currentMemberId()) {
          throw new Error("Action réservée au personnel autorisé.");
        }
        const year = Number(args.year || new Date().getFullYear());
        const txs = Array.isArray(args.transactions) ? args.transactions : [];
        const useAi = args.useAi !== false && args.use_ai !== false;
        const yid = ensureYearSync(db, year);
        const periods = queryAll(
          db,
          "SELECT id, period_month, label FROM contribution_periods WHERE year_id = ? ORDER BY period_month ASC",
          [yid]
        );
        const members = queryAll(
          db,
          "SELECT id, card_number, last_name, first_name, payment_method, status FROM members"
        );
        const norm = (s) =>
          String(s || "")
            .normalize("NFD")
            .replace(/[\u0300-\u036f]/g, "")
            .toUpperCase()
            .replace(/[^A-Z0-9\s]/g, " ")
            .replace(/\s+/g, " ")
            .trim();
        const yieldFrame = () => new Promise((r) => setTimeout(r, 0));

        const memberIndex = members.map((m) => {
          const ln = norm(m.last_name);
          const fn = norm(m.first_name);
          const fnTokens = fn.split(" ").filter((t) => t.length >= 2);
          const lnTokens = ln.split(" ").filter((t) => t.length >= 2);
          return { m, ln, fn, fnTokens, lnTokens, allTokens: [...lnTokens, ...fnTokens] };
        });

        const byCard = new Map();
        for (const m of members) {
          byCard.set(String(m.card_number || "").toUpperCase().replace(/\s+/g, ""), m);
        }
        const mapPeriod = (month) => {
          for (let i = periods.length - 1; i >= 0; i--) {
            if (Number(periods[i].period_month) <= month) return periods[i];
          }
          return periods[0] || null;
        };
        const extractSenderKey = (op) => {
          const m = String(op || "").match(/\/(?:FRM|ORIG)\s+([^/]+)/i);
          return norm(m ? m[1] : String(op || "").slice(0, 60));
        };
        const scoreCandidates = (opNorm) => {
          const opTokens = new Set(opNorm.split(" ").filter((t) => t.length >= 3));
          if (opTokens.size === 0) return [];
          const scored = [];
          for (const entry of memberIndex) {
            let score = 0;
            if (entry.ln.length >= 3 && opNorm.includes(entry.ln)) score += 3;
            for (const lt of entry.lnTokens) {
              if (lt.length >= 3 && opTokens.has(lt)) score += 2;
            }
            for (const ft of entry.fnTokens) {
              if (ft.length >= 3 && opTokens.has(ft)) score += 1.5;
              else if (ft.length >= 4 && opNorm.includes(ft.slice(0, 4))) score += 0.7;
            }
            if (score >= 2) scored.push({ m: entry.m, score });
          }
          scored.sort((a, b) => b.score - a.score);
          return scored.slice(0, 6);
        };

        emitTauriEvent("transactions://progress", { done: 0, total: txs.length, percent: 2 });
        await yieldFrame();

        // Phase 1: Deterministic multi-level matching (rules + sender memory)
        const senderMemory = new Map();
        const items = [];
        const aiQueue = []; // { idx, senderKey, tx, candidates }

        for (let idx = 0; idx < txs.length; idx++) {
          const tx = txs[idx];
          const p = mapPeriod(Number(tx.month || 1));
          const txt = norm(`${tx.libelleCourt || ""} ${tx.typeOperation || ""} ${tx.libelleOperation || ""}`);
          if (
            txt.includes("COMMISSION") ||
            txt.includes("FRAIS") ||
            txt.includes("AGIOS") ||
            txt.includes("CHEQUE") ||
            txt.includes("PRELEVEMENT") ||
            Number(tx.montant || 0) <= 0
          ) {
            items.push({
              ...tx,
              bucket: "ignored",
              statusLabel: "Non applicable",
              method: "bank_fee",
              confidence: 1.0,
              details: "Frais bancaire / débit",
              extractedSender: tx.libelleCourt || "",
              memberId: null,
              cardNumber: null,
              memberName: null,
              targetPeriodId: p?.id || null,
              targetPeriodMonth: p ? Number(p.period_month) : null,
              targetPeriodLabel: p?.label || null,
            });
          } else {
            const op = String(tx.libelleOperation || "");
            const opNorm = norm(op);
            const senderKey = extractSenderKey(op);
            const cands = [
              ...Array.from(op.matchAll(/\b([0-9]{3}[A-Za-z])\b/g)).map((m) => m[1].toUpperCase()),
              ...Array.from(op.matchAll(/\b([A-Za-z]{2})\s*([0-9]{1,2})\b/g)).map((m) =>
                (m[1] + m[2]).toUpperCase()
              ),
            ];
            let matched = null;
            let method = "none";
            for (const c of cands) {
              if (byCard.has(c)) {
                matched = byCard.get(c);
                method = "direct_card";
                break;
              }
            }
            if (!matched) {
              const nameHits = memberIndex
                .filter((e) => e.ln.length >= 3 && (e.fnTokens[0]?.length || 0) >= 3 && opNorm.includes(e.ln) && opNorm.includes(e.fnTokens[0]))
                .map((e) => e.m);
              if (nameHits.length === 1) {
                matched = nameHits[0];
                method = "exact_name";
              } else if (nameHits.length > 1) {
                const top = nameHits[0];
                items.push({
                  ...tx,
                  bucket: "to_check",
                  statusLabel: "À vérifier — Ambiguïté",
                  method: "fuzzy_name",
                  confidence: 0.72,
                  details: `${nameHits.length} candidats homonymes`,
                  extractedSender: senderKey.slice(0, 48),
                  memberId: top.id,
                  cardNumber: top.card_number,
                  memberName: `${top.last_name} ${top.first_name}`,
                  targetPeriodId: p?.id || null,
                  targetPeriodMonth: p ? Number(p.period_month) : null,
                  targetPeriodLabel: p?.label || null,
                });
                aiQueue.push({ idx, senderKey, tx, candidates: nameHits.slice(0, 6) });
                continue;
              }
            }
            if (matched) {
              if (senderKey.length >= 6) senderMemory.set(senderKey, matched);
              items.push({
                ...tx,
                bucket: "found",
                statusLabel: "OK",
                method,
                confidence: 1.0,
                details: method === "direct_card" ? `Code carte ${matched.card_number}` : "Correspondance nom/prénom",
                extractedSender: senderKey.slice(0, 48),
                memberId: matched.id,
                cardNumber: matched.card_number,
                memberName: `${matched.last_name} ${matched.first_name}`,
                targetPeriodId: p?.id || null,
                targetPeriodMonth: p ? Number(p.period_month) : null,
                targetPeriodLabel: p?.label || null,
              });
            } else {
              const fuzzy = scoreCandidates(opNorm);
              items.push({
                ...tx,
                bucket: fuzzy.length > 0 ? "to_check" : "not_found",
                statusLabel: fuzzy.length > 0 ? "À vérifier" : "Non identifié",
                method: fuzzy.length > 0 ? "fuzzy_name" : "none",
                confidence: fuzzy.length > 0 ? 0.55 : 0.0,
                details: cands.length
                  ? `Code absent : ${cands.join(", ")}`
                  : fuzzy.length > 0
                  ? `${fuzzy.length} candidat(s) proche(s)`
                  : "Aucun adhérent trouvé",
                extractedSender: senderKey.slice(0, 48),
                memberId: fuzzy[0]?.m.id || null,
                cardNumber: fuzzy[0]?.m.card_number || null,
                memberName: fuzzy[0] ? `${fuzzy[0].m.last_name} ${fuzzy[0].m.first_name}` : null,
                targetPeriodId: p?.id || null,
                targetPeriodMonth: p ? Number(p.period_month) : null,
                targetPeriodLabel: p?.label || null,
              });
              if (fuzzy.length > 0) {
                aiQueue.push({ idx, senderKey, tx, candidates: fuzzy.map((f) => f.m) });
              }
            }
          }

          if (idx % 120 === 0 || idx + 1 === txs.length) {
            const pct = useAi && aiQueue.length > 0
              ? Math.round(((idx + 1) * 40) / Math.max(1, txs.length))
              : Math.round(((idx + 1) * 100) / Math.max(1, txs.length));
            emitTauriEvent("transactions://progress", {
              done: idx + 1,
              total: txs.length,
              percent: Math.min(99, pct),
            });
            await yieldFrame();
          }
        }

        // Apply sender memory pass for recurring senders already confirmed by card/name
        const remainingAi = [];
        for (const q of aiQueue) {
          const remembered = q.senderKey.length >= 6 ? senderMemory.get(q.senderKey) : null;
          if (remembered) {
            items[q.idx] = {
              ...items[q.idx],
              bucket: "found",
              statusLabel: "OK",
              method: "sender_memory",
              confidence: 0.95,
              details: `Émetteur habituel (${remembered.card_number})`,
              memberId: remembered.id,
              cardNumber: remembered.card_number,
              memberName: `${remembered.last_name} ${remembered.first_name}`,
            };
          } else {
            remainingAi.push(q);
          }
        }

        // Phase 2: Real AI disambiguation via /api/ai-proxy (deduplicated by senderKey)
        let aiActive = false;
        let aiRequestsSent = 0;
        let aiResolvedCount = 0;
        const aiCfg = window.__NDIMBELENTE_AI_CONFIG__ || {};
        if (useAi && remainingAi.length > 0) {
          const groups = new Map();
          for (const q of remainingAi) {
            const gKey = q.senderKey || `row_${q.idx}`;
            if (!groups.has(gKey)) {
              groups.set(gKey, { sample: q, indices: [q.idx] });
            } else {
              groups.get(gKey).indices.push(q.idx);
            }
          }
          const groupList = Array.from(groups.values());
          const totalGroups = groupList.length;
          let completedGroups = 0;
          let cursor = 0;
          let proxyReachable = true;

          let useDirectBrowser = false;
          const aiProvider = String(aiCfg.provider || "typesafe").toLowerCase();
          const aiModel = String(aiCfg.model || (aiProvider === "gemini" ? "gemini-2.0-flash" : aiProvider === "openai" ? "gpt-4o-mini" : "jev-latest"));
          const aiBase = String(aiCfg.baseUrl || (aiProvider === "gemini" ? "https://generativelanguage.googleapis.com" : aiProvider === "openai" ? "https://api.openai.com/v1" : "https://api.typesafe.ai")).replace(/\/+$/, "");
          const aiKey = String(aiCfg.apiKey || "").trim();

          const callAiDirect = async (state, criteria, instructions) => {
            if (!aiKey) return null;
            if (aiProvider === "typesafe") {
              const r = await fetch(`${aiBase}/v1/systemone`, {
                method: "POST",
                headers: { "Content-Type": "application/json", Authorization: `Bearer ${aiKey}` },
                body: JSON.stringify({
                  model: aiModel,
                  state,
                  questions: { member: { type: "choice", instructions, criteria } },
                }),
              });
              if (!r.ok) return null;
              const j = await r.json().catch(() => null);
              const ans = j?.answers?.member;
              return ans ? { choice: String(ans.choice || "").toUpperCase(), conf: Number(ans.confidence || 0) } : null;
            }
            if (aiProvider === "gemini") {
              const prompt = `${instructions}\n\n${state}\n\nCandidats possibles (réponds UNIQUEMENT en JSON {"choice":"<CODE ou NONE>","confidence":0.0..1.0}):\n${JSON.stringify(criteria)}`;
              const r = await fetch(
                `${aiBase}/v1beta/models/${encodeURIComponent(aiModel)}:generateContent?key=${encodeURIComponent(aiKey)}`,
                {
                  method: "POST",
                  headers: { "Content-Type": "application/json" },
                  body: JSON.stringify({
                    contents: [{ parts: [{ text: prompt }] }],
                    generationConfig: { responseMimeType: "application/json", temperature: 0.0 },
                  }),
                }
              );
              if (!r.ok) return null;
              const j = await r.json().catch(() => null);
              const txt = j?.candidates?.[0]?.content?.parts?.[0]?.text || "";
              const parsed = JSON.parse(txt);
              return { choice: String(parsed.choice || "NONE").toUpperCase(), conf: Number(parsed.confidence ?? 0.85) };
            }
            // OpenAI-compatible
            const r = await fetch(`${aiBase}/chat/completions`, {
              method: "POST",
              headers: { "Content-Type": "application/json", Authorization: `Bearer ${aiKey}` },
              body: JSON.stringify({
                model: aiModel,
                temperature: 0,
                response_format: { type: "json_object" },
                messages: [
                  { role: "system", content: `${instructions} Réponds uniquement en JSON {"choice":"<CODE ou NONE>","confidence":0.0..1.0}.` },
                  { role: "user", content: `${state}\nCandidats:\n${JSON.stringify(criteria)}` },
                ],
              }),
            });
            if (!r.ok) return null;
            const j = await r.json().catch(() => null);
            const txt = j?.choices?.[0]?.message?.content || "";
            const parsed = JSON.parse(txt);
            return { choice: String(parsed.choice || "NONE").toUpperCase(), conf: Number(parsed.confidence ?? 0.85) };
          };

          const callAiForGroup = async (grp) => {
            if (!proxyReachable && !useDirectBrowser) return;
            const { tx, candidates } = grp.sample;
            const criteria = { NONE: "Aucun de ces adhérents ne correspond au libellé bancaire" };
            for (const c of candidates) {
              criteria[c.card_number] = `Adhérent ${c.card_number} : ${c.last_name} ${c.first_name}`;
            }
            const state = `Opération bancaire du ${tx.dateOperation} (${Number(tx.montant || 0).toFixed(2)} €) — Libellé: ${tx.libelleOperation}`;
            const instructions =
              "Identifie quel adhérent de l'association correspond à ce virement bancaire (nom, prénom, abréviation ou code carte). Choisis NONE si aucun ne correspond clairement.";
            const body = {
              state,
              questions: {
                member: {
                  type: "choice",
                  instructions,
                  criteria,
                },
              },
            };
            let decision = null;
            try {
              if (proxyReachable && !useDirectBrowser) {
                const r = await fetch("/api/ai-proxy", {
                  method: "POST",
                  headers: { "Content-Type": "application/json" },
                  body: JSON.stringify({ body }),
                });
                if (r.status === 404 || r.status === 405) {
                  proxyReachable = false;
                  useDirectBrowser = Boolean(aiKey);
                } else {
                  const j = await r.json().catch(() => null);
                  if (r.ok && j?.ok) {
                    const ans = j.data?.answers?.member;
                    decision = ans ? { choice: String(ans.choice || "").toUpperCase(), conf: Number(ans.confidence || 0) } : null;
                  }
                }
              }
              if (!decision && useDirectBrowser) {
                decision = await callAiDirect(state, criteria, instructions);
              }
              if (decision) {
                aiActive = true;
                aiRequestsSent += 1;
                const { choice, conf } = decision;
                if (choice && choice !== "NONE" && byCard.has(choice)) {
                  const chosen = byCard.get(choice);
                  aiResolvedCount += grp.indices.length;
                  const pctConf = Math.round(conf * 100);
                  for (const rowIdx of grp.indices) {
                    items[rowIdx] = {
                      ...items[rowIdx],
                      bucket: conf >= 0.72 ? "found" : "to_check",
                      statusLabel: conf >= 0.72 ? "OK (IA)" : "À vérifier (IA)",
                      method: "ai_decision",
                      confidence: conf,
                      details: `Arbitrage IA (${pctConf}%) — ${chosen.card_number}`,
                      memberId: chosen.id,
                      cardNumber: chosen.card_number,
                      memberName: `${chosen.last_name} ${chosen.first_name}`,
                    };
                  }
                } else if (choice === "NONE" && conf >= 0.75) {
                  for (const rowIdx of grp.indices) {
                    items[rowIdx] = {
                      ...items[rowIdx],
                      bucket: "not_found",
                      statusLabel: "Non identifié (IA)",
                      method: "ai_decision",
                      confidence: conf,
                      details: `IA : aucun candidat fiable (${Math.round(conf * 100)}%)`,
                      memberId: null,
                      cardNumber: null,
                      memberName: null,
                    };
                  }
                }
              }
            } catch {
              proxyReachable = false;
              useDirectBrowser = false;
            }
          };

          const workerCount = Math.min(6, totalGroups);
          const workers = Array.from({ length: workerCount }, async () => {
            while (cursor < totalGroups && proxyReachable) {
              const myIdx = cursor++;
              await callAiForGroup(groupList[myIdx]);
              completedGroups += 1;
              const pct = 40 + Math.round((completedGroups * 59) / Math.max(1, totalGroups));
              emitTauriEvent("transactions://progress", {
                done: Math.round((pct * txs.length) / 100),
                total: txs.length,
                percent: Math.min(99, pct),
              });
              await yieldFrame();
            }
          });
          await Promise.all(workers);
          console.info(
            `[Ndimbelente AI] ${aiRequestsSent} requête(s) envoyée(s) au fournisseur (${aiResolvedCount} opération(s) résolue(s) par IA).`
          );
        }

        emitTauriEvent("transactions://progress", {
          done: txs.length,
          total: txs.length,
          percent: 100,
        });

        return {
          year,
          total: items.length,
          foundCount: items.filter((i) => i.bucket === "found").length,
          toCheckCount: items.filter((i) => i.bucket === "to_check").length,
          notFoundCount: items.filter((i) => i.bucket === "not_found").length,
          ignoredCount: items.filter((i) => i.bucket === "ignored").length,
          aiEnabled: aiActive,
          aiProvider: aiActive ? (aiCfg.provider || "typesafe") : "web-rules",
          items,
        };
      }

      case "apply_bank_transactions": {
        if (currentMemberId()) {
          throw new Error("Action réservée au personnel autorisé.");
        }
        const year = Number(args.year || new Date().getFullYear());
        const items = Array.isArray(args.items) ? args.items : [];
        const yid = ensureYearSync(db, year);
        const yRow = queryOne(db, "SELECT monthly_amount FROM contribution_years WHERE id = ?", [yid]);
        const monthly = Number(yRow?.monthly_amount ?? 20);
        const grouped = new Map();
        let totalAmount = 0;
        let appliedTransactions = 0;
        for (const it of items) {
          if (!it.memberId || !it.periodId || Number(it.amount || 0) <= 0) continue;
          const k = `${it.memberId}::${it.periodId}`;
          const prev = grouped.get(k) || { memberId: it.memberId, periodId: it.periodId, sum: 0, notes: [] };
          prev.sum += Number(it.amount);
          if (it.note) prev.notes.push(it.note);
          grouped.set(k, prev);
          totalAmount += Number(it.amount);
          appliedTransactions += 1;
        }
        const entries = Array.from(grouped.values());
        const totalCells = entries.length;
        const yieldFrame = () => new Promise((r) => setTimeout(r, 0));
        emitTauriEvent("transactions://apply-progress", {
          done: 0,
          total: totalCells,
          percent: 2,
          phase: "Mise à jour des cotisations…",
        });
        await yieldFrame();

        let updatedCells = 0;
        for (let i = 0; i < entries.length; i++) {
          const { memberId, periodId, sum, notes } = entries[i];
          const existing = queryOne(
            db,
            "SELECT id, amount_paid FROM member_period_entries WHERE member_id = ? AND period_id = ?",
            [memberId, periodId]
          );
          // Replace existing value with the statement total for this period (idempotent — no accumulation across re-imports)
          const prevPaid = Number(existing?.amount_paid || 0);
          const changed = !existing || Math.abs(prevPaid - sum) > 0.0001;
          const noteStr = notes.length ? notes.join(" | ") : "Import relevé bancaire";
          if (existing) {
            if (changed) {
              db.run(
                "UPDATE member_period_entries SET amount_paid = ?, note = ? WHERE id = ?",
                [sum, noteStr, existing.id]
              );
            } else {
              db.run(
                "UPDATE member_period_entries SET note = ? WHERE id = ?",
                [noteStr, existing.id]
              );
            }
          } else {
            db.run(
              "INSERT INTO member_period_entries (id, member_id, period_id, amount_due, amount_paid, note) VALUES (?, ?, ?, ?, ?, ?)",
              [uuid(), memberId, periodId, monthly, sum, noteStr]
            );
          }
          updatedCells += 1;
          if (updatedCells % 25 === 0 || updatedCells === totalCells) {
            const pct = Math.round((updatedCells * 85) / Math.max(1, totalCells));
            emitTauriEvent("transactions://apply-progress", {
              done: updatedCells,
              total: totalCells,
              percent: Math.max(5, Math.min(85, pct)),
              phase: `Mise à jour des périodes (${updatedCells} / ${totalCells})…`,
            });
            await yieldFrame();
          }
        }

        emitTauriEvent("transactions://apply-progress", {
          done: totalCells,
          total: totalCells,
          percent: 90,
          phase: "Sauvegarde locale et synchronisation Firebase…",
        });
        await yieldFrame();
        await persistDb();
        await pushFirestoreLive();

        emitTauriEvent("transactions://apply-progress", {
          done: totalCells,
          total: totalCells,
          percent: 100,
          phase: "Terminé et synchronisé",
        });
        return { appliedTransactions, updatedCells, totalAmount };
      }

      case "list_printers":
        return [{ name: "Imprimante navigateur (Web)", isDefault: true }];

      case "print_receipt": {
        const receipt = args.input?.receipt || {};
        const fmt = (receipt.format || "mini").toLowerCase();
        const isMini = fmt === "mini";
        const settings = getSettingsObj(db);
        const widthMm = isMini ? Math.max(48, Number(settings.receiptMiniWidthMm || 80)) : 210;
        const previewEl = document.querySelector(".receipt-screen-preview");
        const previewHtml = previewEl ? previewEl.innerHTML.trim() : "";

        const esc = (s) =>
          String(s ?? "")
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;");
        const fmtEur = (v) => `${Number(v || 0).toFixed(2)} €`;

        const fallbackHtml = [
          `<div style="font-weight:700">${esc(receipt.orgName || settings.orgName)}</div>`,
          `<div>Reçu de cotisation — ${esc(receipt.year || "")}</div>`,
          `<div>${new Date().toLocaleString("fr-FR")}</div>`,
          `<div>------------------------------</div>`,
          `<div>Membre : ${esc(receipt.memberName)}</div>`,
          `<div>N° carte : ${esc(receipt.cardNumber)}</div>`,
          `<div>Date de paiement : ${esc(receipt.paymentDate)}</div>`,
          `<div>Mode de paiement : ${esc(receipt.paymentMethod || "—")}</div>`,
          `<div style="font-weight:700">Montant Reçu : ${fmtEur(receipt.amount)}</div>`,
          `<div>Nouveau Solde : ${fmtEur(receipt.totalPaidYear)} / ${fmtEur(receipt.yearTotalDue)}</div>`,
          `<div>Reste à payer : ${fmtEur(receipt.debtBefore)}</div>`,
          `<div>------------------------------</div>`,
          `<div>Merci pour votre solidarité</div>`,
        ].join("");

        const rawReceiptHtml = previewHtml || fallbackHtml;
        // Strip leading AND trailing empty <div><br></div> / <br> lines on Mini(POS)
        // so zero wasted paper is added at top or bottom.
        const receiptHtml = isMini
          ? rawReceiptHtml
              .replace(/^(?:<div[^>]*>\s*<br\s*\/?>\s*<\/div>|\s*<br\s*\/?>)+/i, "")
              .replace(/(?:<div[^>]*>\s*<br\s*\/?>\s*<\/div>|\s*<br\s*\/?>)+$/i, "")
          : rawReceiptHtml;

        const docHtml = `<!doctype html>
<html lang="fr">
<head>
  <meta charset="utf-8" />
  <title>Reçu NDIMBELENTÉ</title>
  <style>
    @page {
      ${isMini ? "size: portrait; margin: 0mm;" : "size: A4 portrait; margin: 15mm;"}
    }
    * { box-sizing: border-box; color: #000 !important; }
    html, body {
      margin: 0 !important;
      padding: 0 !important;
      background: #fff;
      color: #000;
      width: 100%;
      max-width: ${isMini ? `${widthMm}mm` : "none"};
      height: auto !important;
      min-height: 0 !important;
      font-family: ${
        isMini
          ? "Consolas, 'Liberation Mono', 'Courier New', monospace"
          : "-apple-system, BlinkMacSystemFont, Arial, Helvetica, sans-serif"
      };
      font-size: ${isMini ? "7.5pt" : "11pt"};
      line-height: ${isMini ? "1.08" : "1.5"};
      letter-spacing: ${isMini ? "-0.2px" : "normal"};
    }
    div, p {
      margin: 0 !important;
      padding: 0 !important;
      ${isMini ? "font-size: 7.5pt !important; line-height: 1.08 !important;" : ""}
      word-break: break-word;
      overflow-wrap: anywhere;
    }
    ${isMini ? "div:has(> br:only-child) { height: 2mm !important; line-height: 2mm !important; overflow: hidden !important; }" : ""}
    b, strong { font-weight: 700; }
  </style>
</head>
<body>${receiptHtml}</body>
</html>`;

        // Print via a clean full-height off-screen iframe in the SAME window so Chrome/Safari/Firefox
        // open the native full-size print modal (not a cramped popup) with zero Tailwind/input.css conflicts.
        document.getElementById("ndimbelente-print-frame")?.remove();
        const iframe = document.createElement("iframe");
        iframe.id = "ndimbelente-print-frame";
        iframe.style.position = "fixed";
        iframe.style.left = "-9999px";
        iframe.style.top = "0";
        iframe.style.width = isMini ? `${widthMm}mm` : "210mm";
        iframe.style.height = "100vh";
        iframe.style.border = "0";
        document.body.appendChild(iframe);

        const doc = iframe.contentDocument || iframe.contentWindow.document;
        doc.open();
        doc.write(docHtml);
        doc.close();

        const cleanup = () => {
          iframe.remove();
        };
        if (iframe.contentWindow) {
          iframe.contentWindow.addEventListener("afterprint", cleanup, { once: true });
        }
        setTimeout(() => {
          iframe.contentWindow?.focus();
          iframe.contentWindow?.print();
        }, 120);

        return {
          pdfPath: "",
          format: fmt,
          pageWidthMm: widthMm,
          pageHeightMm: isMini ? 210 : 297,
          printerName: "Imprimante navigateur (Web)",
        };
      }

      case "get_app_version_info":
        return { version: "0.1.25", channel: "web" };

      case "check_for_update":
        return {
          available: false,
          currentVersion: "0.1.25",
          latestVersion: "0.1.25",
          channel: "web",
          releaseUrl: null,
          downloadUrl: null,
          assetName: null,
          notes: "Version Web statique à jour.",
        };

      default:
        console.warn(`[web-bridge] Unhandled command: ${cmd}`, args);
        throw new Error(`Commande « ${cmd} » non disponible en mode Web statique.`);
    }
  }

  window.__NDIMBELENTE_WEB__ = true;
  window.__TAURI__ = {
    core: { invoke },
    event: {
      listen: async (name, handler) => {
        if (!tauriListeners.has(name)) tauriListeners.set(name, new Set());
        tauriListeners.get(name).add(handler);
        return () => tauriListeners.get(name)?.delete(handler);
      },
    },
  };
  console.info("[Ndimbelente] Web static bridge active (sql.js + Firestore Realtime).");
})();
