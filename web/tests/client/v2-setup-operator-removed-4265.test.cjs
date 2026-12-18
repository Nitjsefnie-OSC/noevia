"use strict";
// noevia#4265: setUpDownloaded must distinguish HTTP 409 code="operator_removed" from "exists".
const test = require("node:test");
const assert = require("node:assert/strict");
const { startServer, withDom, json } = require("./v2-dom-harness.cjs");

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test("setUpDownloaded returns removed on 409 code=operator_removed and exists on plain 409", async () => {
  await withDom(server, {
    role: "admin",
    hash: "#/engine",
    handler: (url, method) => {
      if (method === "POST" && url.includes("/sections/removed-model/safe-defaults")) {
        return json({ detail: "section was removed by an operator", code: "operator_removed" }, 409);
      }
      if (method === "POST" && url.includes("/sections/existing-model/safe-defaults")) {
        return json({ detail: "settings already exist for this model" }, 409);
      }
      return json({}, 404);
    },
  }, async (d) => {
    const { setUpDownloaded } = await d.ssr("/src/v2/data/engine-api.ts");
    assert.equal(await setUpDownloaded("removed-model.gguf"), "removed");
    assert.equal(await setUpDownloaded("existing-model.gguf"), "exists");
  });
});
