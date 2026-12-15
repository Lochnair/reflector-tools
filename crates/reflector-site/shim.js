import * as BunnySDK from "https://esm.sh/@bunny.net/edgescript-sdk@0.12.0";

initSync({ module: Uint8Array.from(atob(WASM), (c) => c.charCodeAt(0)) });

const NODE = `
country = "NL"

[[endpoints]]
protocol = "irtt"
endpoint = "109.205.214.114:2112"
`;

BunnySDK.net.http.serve((request) =>
  Response.json({ country: request.bunny?.country ?? null, pool: JSON.parse(pool(NODE)) })
);
