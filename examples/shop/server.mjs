// Demo server for the requests in this directory. Needs Node.js 18 or later.
//
// Usage: node examples/shop/server.mjs [port]

import { createServer } from "node:http";
import { setTimeout as sleep } from "node:timers/promises";

const port = Number(process.argv[2] ?? 8080);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  console.error(`\`${process.argv[2]}\` is not a port. Use a number from 1 to 65535.`);
  process.exit(1);
}
// Must match `environments/local.yml`.
const user = "alice";
const password = "demo-password";
const token = "demo-token";

let lastOrder = 1000;

function answer(method, path, headers, body) {
  if (method === "POST" && path === "/login") {
    return body?.user === user && body.password === password
      ? [200, { token }]
      : [401, { error: "wrong user or password" }];
  }
  if (path !== "/orders") {
    return [404, { error: "not found" }];
  }
  if (headers.authorization !== `Bearer ${token}`) {
    return [401, { error: "log in first" }];
  }
  if (method === "GET") {
    return [200, { orders: [{ id: 1000, sku: "book-42", qty: 1 }] }];
  }
  if (method === "POST") {
    return body?.sku && body.qty >= 1
      ? [201, { id: ++lastOrder, sku: body.sku, qty: body.qty }]
      : [422, { error: "`qty` must be at least 1" }];
  }
  return [405, { error: "method not allowed" }];
}

// Like a real server, this one is slower at times, and a few requests take much
// longer than the rest.
function responseTime() {
  const load = 1 + 0.4 * Math.sin(Date.now() / 1500);
  const extra = Math.random() < 0.02 ? 60 : 0;
  return load * (10 + 20 * (Math.random() + Math.random()) + extra);
}

async function readJson(request) {
  let text = "";
  for await (const chunk of request.setEncoding("utf8")) {
    text += chunk;
  }
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

const server = createServer(async (request, response) => {
  try {
    const body = await readJson(request);
    const path = request.url.split("?")[0];
    const [status, result] = answer(request.method, path, request.headers, body);
    await sleep(responseTime());
    response.writeHead(status, { "content-type": "application/json" });
    response.end(JSON.stringify(result));
  } catch {
    // The client closed the connection, for example at the end of a test.
    response.destroy();
  }
});

server.on("error", (error) => {
  console.error(
    error.code === "EADDRINUSE"
      ? `Port ${port} is already in use. Stop the other program, or choose a port:\n` +
          "  node examples/shop/server.mjs 8081\n" +
          "  brunt load examples/shop --scenario checkout --var baseUrl=http://127.0.0.1:8081"
      : `Could not start the server: ${error.message}`,
  );
  process.exitCode = 1;
});

// Only reachable from this computer.
server.listen(port, "127.0.0.1", () => {
  console.log(`Demo shop on http://127.0.0.1:${port}, press Ctrl-C to stop`);
});
