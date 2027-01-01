// Local static SPA server for testing `dist/` on port 2003.
import { existsSync, statSync } from "node:fs";
import { extname, join, normalize, resolve } from "node:path";

const PORT = Number(process.env.PORT || 2003);
const DIST_DIR = resolve("dist");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".gz": "application/gzip",
  ".db": "application/octet-stream",
};

if (!existsSync(DIST_DIR)) {
  console.error("dist/ not found — run `bun run web:build` first.");
  process.exit(1);
}

const server = Bun.serve({
  port: PORT,
  async fetch(req) {
    const url = new URL(req.url);
    let pathname = decodeURIComponent(url.pathname);

    // Local CORS-free proxy for AI Decision Provider during web testing
    if (pathname === "/api/ai-proxy" && req.method === "POST") {
      try {
        const provider = (process.env.PROVIDER_DECISION_MODEL || "typesafe").trim().toLowerCase();
        const model = (process.env.DECISION_MODEL || "jev-latest").trim();
        const base = (process.env.PROVIDER_DECISION_BASE_URL || "https://api.typesafe.ai")
          .trim()
          .replace(/\/+$/, "");
        const key = (
          process.env.PROVIDER_DECISION_MODEL_KEY ||
          process.env.TYPESAFE_API_KEY ||
          ""
        ).trim();
        if (!key) {
          return Response.json({ ok: false, error: "PROVIDER_DECISION_MODEL_KEY non défini" }, { status: 400 });
        }
        const incoming = await req.json();
        const t0 = performance.now();
        let targetUrl, fetchOpts;
        if (provider === "typesafe") {
          targetUrl = `${base}/v1/systemone`;
          const payload = incoming.health
            ? {
                model,
                state: "Health check ping",
                questions: {
                  ok: {
                    type: "choice",
                    instructions: "Is this a health check ping?",
                    criteria: { yes: "Health check ping", no: "Other" },
                  },
                },
              }
            : { model, ...incoming.body };
          fetchOpts = {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` },
            body: JSON.stringify(payload),
          };
        } else if (provider === "gemini") {
          const m = model || "gemini-2.0-flash";
          targetUrl = incoming.health
            ? `${base || "https://generativelanguage.googleapis.com"}/v1beta/models/${m}?key=${encodeURIComponent(key)}`
            : `${base || "https://generativelanguage.googleapis.com"}/v1beta/models/${m}:generateContent?key=${encodeURIComponent(key)}`;
          fetchOpts = incoming.health
            ? { method: "GET" }
            : { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(incoming.body) };
        } else {
          const b = base || "https://api.openai.com/v1";
          targetUrl = incoming.health ? `${b}/models` : `${b}/chat/completions`;
          fetchOpts = incoming.health
            ? { method: "GET", headers: { Authorization: `Bearer ${key}` } }
            : {
                method: "POST",
                headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` },
                body: JSON.stringify({ model: model || "gpt-4o-mini", ...incoming.body }),
              };
        }
        const upstream = await fetch(targetUrl, fetchOpts);
        const ms = Math.round(performance.now() - t0);
        const text = await upstream.text();
        let data = null;
        try { data = JSON.parse(text); } catch { data = { raw: text }; }
        return Response.json({ ok: upstream.ok, status: upstream.status, latencyMs: ms, data });
      } catch (e) {
        return Response.json({ ok: false, error: String(e?.message || e) }, { status: 502 });
      }
    }

    if (pathname === "/") pathname = "/index.html";

    const safe = normalize(pathname).replace(/^(\.\.[/\\])+/, "");
    let filePath = join(DIST_DIR, safe);

    if (!existsSync(filePath) || statSync(filePath).isDirectory()) {
      // SPA fallback for client-side routes like /app, /login, etc.
      filePath = join(DIST_DIR, "index.html");
    }

    const ext = extname(filePath).toLowerCase();
    if (ext === ".html") {
      // Strip any dev-only Trunk autoreload websocket snippet so static serving has zero WS errors.
      const html = await Bun.file(filePath).text();
      const cleaned = html.replace(
        /<script>[\s\S]*?__TRUNK_ADDRESS__[\s\S]*?<\/script>/g,
        ""
      );
      return new Response(cleaned, {
        headers: {
          "Content-Type": MIME[ext],
          "Cache-Control": "no-cache",
        },
      });
    }
    return new Response(Bun.file(filePath), {
      headers: {
        "Content-Type": MIME[ext] || "application/octet-stream",
        "Cache-Control": "no-store",
      },
    });
  },
});

console.log(`Ndimbelente static web running at http://localhost:${server.port}`);
