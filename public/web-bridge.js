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

  let dbPromise = null;
  let dbInstance = null;
  let firebaseCtx = null;
  let collabMetaCache = null;

  async function loadCollabMeta() {
    if (collabMetaCache) return collabMetaCache;
    try {
      const res = await fetch("/public/collab-meta.json", { cache: "no-store" });
      if (res.ok) {
        collabMetaCache = await res.json();
        return collabMetaCache;
      }
    } catch {
      // ignore
    }
    return null;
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
    return (Number(monthly) || 20) * 2;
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

  async function fetchRemoteSnapshotBytes() {
    // 1. Try Firebase Storage `snapshots/latest.db.gz`
    const fb = await initFirebase();
    if (fb) {
      try {
        const r = fb.storageMod.ref(fb.storage, "snapshots/latest.db.gz");
        const buf = await fb.storageMod.getBytes(r);
        return await gunzip(new Uint8Array(buf));
      } catch {
        // Fallback to local seed
      }
    }
    // 2. Try local `/public/seed.db.gz` (available during local port 2003 testing)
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
      let raw = await idbGet(IDB_KEY);
      let db = raw ? new SQL.Database(new Uint8Array(raw)) : null;
      if (db) {
        ensureSchemaAndSeed(db);
        // If a previous visit cached an empty DB (0 staff), automatically load the baked/remote seed.
        const staffCount = Number(scalar(db, "SELECT COUNT(*) FROM staff") || 0);
        if (staffCount === 0) {
          const remote = await fetchRemoteSnapshotBytes();
          if (remote) {
            db.close();
            db = new SQL.Database(new Uint8Array(remote));
          }
        }
      } else {
        const remote = await fetchRemoteSnapshotBytes();
        db = remote ? new SQL.Database(new Uint8Array(remote)) : new SQL.Database();
      }
      ensureSchemaAndSeed(db);
      dbInstance = db;
      await persistDb();
      initFirebase();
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

  // ── Command Router ─────────────────────────────────────────────────────────
  async function invoke(cmd, args = {}) {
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
          `SELECT id, year_id, period_month, label, meeting_date, collect_start, collect_end, sort_order, label_color
           FROM contribution_periods WHERE year_id = ? ORDER BY sort_order, period_month`,
          [yid]
        );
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
        const rows = members.map((member) => {
          const meta = queryOne(
            db,
            "SELECT prior_december_debt, ristourne, total_paid, december_debt FROM member_year_meta WHERE member_id = ? AND year_id = ?",
            [member.id, yid]
          ) || { prior_december_debt: 0, ristourne: 0, total_paid: 0, december_debt: 0 };

          const periodCells = periods.map((p) => {
            const e = queryOne(
              db,
              "SELECT id, amount_due, amount_paid, note FROM member_period_entries WHERE member_id = ? AND period_id = ?",
              [member.id, p.id]
            );
            return {
              period_id: p.id,
              period_month: p.period_month,
              label: p.label,
              amount_due: e ? Number(e.amount_due || 0) : base,
              amount_paid: e && e.amount_paid != null ? Number(e.amount_paid) : null,
              note: e ? e.note || null : null,
            };
          });
          const total_paid = Number(meta.total_paid || 0);
          const prior = Number(meta.prior_december_debt || 0);
          const rist = Number(meta.ristourne || 0);
          const balance = prior + base * periods.length - total_paid - rist;
          return {
            member,
            prior_december_debt: prior,
            ristourne: rist,
            periods: periodCells,
            total_paid,
            december_debt: balance,
            balance,
          };
        });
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
              `SELECT p.period_month, COALESCE(e.amount_paid, 0) AS paid
               FROM contribution_periods p
               LEFT JOIN member_period_entries e ON e.period_id = p.id AND e.member_id = ?
               WHERE p.year_id = ? ORDER BY p.period_month`,
              [m.id, yp.id]
            );
            const scoped = monthScope
              ? entries.filter((e) => months.includes(e.period_month))
              : entries;
            const paidY = monthScope
              ? scoped.reduce((a, b) => a + Number(b.paid), 0)
              : Number(meta.paid);
            const paidP = scoped.filter((e) => Number(e.paid) > 0.001).length;
            const totalP = scoped.length;
            const bal =
              Number(meta.prior) +
              yp.base * Math.max(1, yp.periods.length) -
              Number(meta.paid) -
              Number(meta.rist);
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
        const meta = await loadCollabMeta();
        if (meta?.uriMasked) return meta.uriMasked;
        const cfg = window.__NDIMBELENTE_FIREBASE_CONFIG__;
        return cfg ? `firebase://${cfg.projectId}` : null;
      }

      case "collab_probe": {
        const meta = await loadCollabMeta();
        const remote = await fetchRemoteSnapshotBytes();
        return {
          ok: true,
          hasHead: Boolean(remote || meta?.headCommitId),
          headCommitId: meta?.headCommitId || localStorage.getItem("ndimbelente.web.lastCommit") || (remote ? "seed" : null),
          commitCount: meta?.commitCount ?? (remote ? 1 : 0),
          message: meta?.uriMasked
            ? `Base distante (${meta.uriMasked}) accessible.`
            : remote
              ? "Base distante accessible."
              : "Aucune sauvegarde distante trouvée.",
        };
      }

      case "collab_connect": {
        const remote = await fetchRemoteSnapshotBytes();
        if (!remote) {
          throw new Error(
            "Aucune sauvegarde distante trouvée sur Firebase Storage (snapshots/latest.db.gz). Publiez d'abord un snapshot depuis l'application ou activez Firebase Storage."
          );
        }
        const SQL = await window.initSqlJs({
          locateFile: (file) =>
            `https://cdnjs.cloudflare.com/ajax/libs/sql.js/1.10.3/${file}`,
        });
        dbInstance = new SQL.Database(remote);
        ensureSchemaAndSeed(dbInstance);
        await persistDb();

        let session = null;
        if (args.username && args.password) {
          session = await invoke("login", {
            input: { username: args.username, password: args.password },
          });
        }
        const status = await invoke("collab_status");
        return {
          needsRemoteLogin: !session,
          status,
          session,
        };
      }

      case "collab_disconnect":
        return null;

      case "collab_status": {
        const isMember = Boolean(currentMemberId());
        const meta = await loadCollabMeta();
        const cfg = window.__NDIMBELENTE_FIREBASE_CONFIG__;
        const masked = meta?.uriMasked || (cfg?.projectId ? `firebase://${cfg.projectId}` : null);
        const connected = Boolean(masked);
        const headId = meta?.headCommitId || localStorage.getItem("ndimbelente.web.lastCommit") || "seed";
        return {
          connected,
          uriMasked: masked,
          defaultUriMasked: masked,
          hasDefaultUri: connected,
          lastCommitId: headId,
          dirty: false,
          keepCommits: 50,
          remoteCommitCount: meta?.commitCount ?? 1,
          remoteHeadId: headId,
          pendingRemotePush: false,
          canPush: !isMember,
          pushRoleIds: [],
          pushStaffIds: [],
          rootStaffId: null,
          localChangeCount: 0,
          remoteAheadCount: 0,
        };
      }

      case "collab_list_commits": {
        const meta = await loadCollabMeta();
        if (meta?.commits && meta.commits.length > 0) {
          return meta.commits;
        }
        const fb = await initFirebase();
        if (!fb) return [];
        try {
          const q = fb.fsMod.query(
            fb.fsMod.collection(fb.db, "collab_commits"),
            fb.fsMod.orderBy("createdAt", "desc"),
            fb.fsMod.limit(50)
          );
          const snap = await fb.fsMod.getDocs(q);
          return snap.docs.map((d, idx) => {
            const data = d.data();
            return {
              id: data.commitId || d.id,
              message: data.message || "",
              authorName: data.authorName || null,
              authorStaffId: data.authorStaffId || null,
              createdAt: data.createdAt || "",
              parentId: data.parentId || null,
              isHead: idx === 0,
            };
          });
        } catch {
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
        const rawBytes = await fetchRemoteSnapshotBytes();
        if (!rawBytes) {
          throw new Error(
            "Aucun snapshot distant trouvé sur Firebase Storage (snapshots/latest.db.gz)."
          );
        }
        const SQL = await window.initSqlJs({
          locateFile: (file) =>
            `https://cdnjs.cloudflare.com/ajax/libs/sql.js/1.10.3/${file}`,
        });
        dbInstance = new SQL.Database(rawBytes);
        ensureSchemaAndSeed(dbInstance);
        await persistDb();
        return invoke("collab_status");
      }

      case "collab_push": {
        if (currentMemberId()) {
          throw new Error("Les membres sont en lecture seule (réception uniquement).");
        }
        const fb = await initFirebase();
        if (!fb) throw new Error("Firebase non configuré");
        const gz = await gzip(db.export());
        const r = fb.storageMod.ref(fb.storage, "snapshots/latest.db.gz");
        await fb.storageMod.uploadBytes(r, gz, { contentType: "application/gzip" });
        const commitId = uuid().slice(0, 8);
        try {
          await fb.fsMod.addDoc(fb.fsMod.collection(fb.db, "collab_commits"), {
            commitId,
            createdAt: new Date().toISOString(),
            authorName: "Web",
            message: args.message || "Synchronisation Web",
            sizeBytes: gz.length,
          });
        } catch {
          // Firestore metadata optional
        }
        localStorage.setItem("ndimbelente.web.lastCommit", commitId);
        return { commitId, cleaned: 0 };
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
        return { version: "0.1.18", channel: "web" };

      case "check_for_update":
        return {
          available: false,
          currentVersion: "0.1.18",
          latestVersion: "0.1.18",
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
      listen: async () => () => {},
    },
  };
  console.info("[Ndimbelente] Web static bridge active (sql.js + Firebase).");
})();
