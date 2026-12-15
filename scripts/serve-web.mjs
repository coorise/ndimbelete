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
