// Isolated release-server process for the worker benchmark and crash test.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { once } from "node:events";
import assert from "node:assert/strict";
export async function serveWebhookStore(
  { exe, dir, env, workers, limit, receiver, pw, key },
  fn,
) {
  const online = !!receiver;
  const child = spawn(exe, ["serve", dir], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "inherit"],
    env: {
      ...env,
      PULSE_HOOK_WORKERS: String(workers),
      PULSE_HOOK_PER_HOST: String(limit),
      ...(online
        ? {
            PULSE_FIXTURE_ADDR: "127.0.0.1:" + receiver.address().port,
            PULSE_HOOK_KEY: key,
          }
        : {}),
    },
  });
  try {
    const [line] = await once(
      createInterface({ input: child.stdout }),
      "line",
      { signal: AbortSignal.timeout(60000) },
    );
    const { http, fixture } = JSON.parse(line);
    assert.equal(fixture, online);
    assert.match(http, /^127\.0\.0\.1:\d+$/);
    let token;
    async function api(body, expectedError) {
      const res = await fetch("http://" + http + (token ? "/api" : "/login"), {
        method: "POST",
        body: JSON.stringify(body),
        redirect: "error",
        headers: {
          "Content-Type": "application/json",
          ...(token ? { Authorization: "Bearer " + token } : {}),
        },
        signal: AbortSignal.timeout(60000),
      });
      assert.equal(res.status, 200);
      const data = await res.json();
      if (expectedError) {
        assert.equal(data.error, expectedError);
        return data;
      }
      assert.ok(!data.error, data.message || data.error);
      return token ? data.ok : data.token;
    }
    token = await api({ user: "admin", password: pw });
    await fn(api);
  } finally {
    if (child.exitCode === null && child.signalCode === null) {
      const exit = once(child, "exit");
      child.kill();
      await exit;
    }
  }
}
