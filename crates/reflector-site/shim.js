import * as BunnySDK from "https://esm.sh/@bunny.net/edgescript-sdk@0.12.0";
import process from "node:process";

initSync({ module: Uint8Array.from(atob(WASM), (c) => c.charCodeAt(0)) });

const MAX_AGE_MS = 5 * 60 * 1000;
let registry = { text: null, fetchedAt: -Infinity };

async function loadRegistry() {
  if (Date.now() - registry.fetchedAt < MAX_AGE_MS) return registry.text;
  try {
    const response = await fetch(process.env.REGISTRY_URL, {
      signal: AbortSignal.timeout(5000),
    });
    if (!response.ok) throw new Error(`status ${response.status}`);
    registry = { text: await response.text(), fetchedAt: Date.now() };
  } catch (error) {
    // An old list beats none.
    console.error(`fetching the registry: ${error}`);
  }
  return registry.text;
}

const HEADERS = {
  "access-control-allow-origin": "*",
  // Answers can depend on the caller's country.
  "cache-control": "private, no-cache",
  "x-content-type-options": "nosniff",
};
const CSP = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; " +
  "connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

BunnySDK.net.http.serve(async (request) => {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("method not allowed\n", { status: 405, headers: { allow: "GET, HEAD" } });
  }
  const { pathname, search } = new URL(request.url);
  if (pathname === "/") {
    return new Response(page(), {
      headers: {
        ...HEADERS,
        "content-type": "text/html; charset=utf-8",
        "content-security-policy": CSP,
      },
    });
  }
  const text = await loadRegistry();
  if (text === null) {
    return new Response("the list isn't available right now\n", { status: 503, headers: HEADERS });
  }
  const answer = api(pathname, search, request.bunny?.country, text);
  return new Response(answer.body, {
    status: answer.status,
    headers: { ...HEADERS, "content-type": answer.content_type },
  });
});
