// A disposable database and reader for local development. The website itself
// only receives the account with scoped read grants.
import { randomBytes } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { populate } from "../market.mjs";
import { connect, running, startStorefront } from "./server.mjs";

export const pickupMigration = {
  op: "migrate",
  version: 1,
  name: "forma_pickup",
  statements: [
    "CREATE DATABASE IF NOT EXISTS market",
    "ALTER TABLE market.products ADD COLUMN IF NOT EXISTS pickup_days INT NOT NULL DEFAULT 2",
  ],
};

export async function withDemo(executable, visit, bootstrapExecutable) {
  const exe = resolve(executable || "target/release/pulsedb");
  const password = randomBytes(32).toString("hex");
  const root = realpathSync(tmpdir());
  const tmp = mkdtempSync(join(root, "pulse-storefront-"));
  const dir = join(tmp, "market");
  const env = { PATH: "" };
  if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
  let child;
  const bootstrap = bootstrapExecutable ? resolve(bootstrapExecutable) : exe;
  try {
    execFileSync(bootstrap, ["init", dir], {
      env: { ...env, PULSE_PASSWORD: password },
      windowsHide: true,
    });
    async function start(binary) {
      child = spawn(binary, ["serve", dir], {
        env: { ...env, PULSE_SHUTDOWN_STDIN: "1" },
        windowsHide: true,
        stdio: ["pipe", "pipe", "inherit"],
      });
      const lines = createInterface({ input: child.stdout });
      const address = await Promise.race([
        once(lines, "line").then(([line]) => JSON.parse(line).http),
        once(child, "exit").then(() => {
          throw Error("Server stopped before startup.");
        }),
        new Promise((_, reject) =>
          setTimeout(() => reject(Error("Startup timeout")), 20000).unref(),
        ),
      ]);
      if (!/^127\.0\.0\.1:\d+$/.test(address))
        throw Error("Expected loopback listener.");
      return Number(address.split(":")[1]);
    }
    let port = await start(bootstrap);
    await populate(port, password);
    if (bootstrap !== exe) {
      const ended = once(child, "exit");
      child.stdin.end("shutdown\n");
      const [code] = await ended;
      if (code !== 0) throw Error("Original store did not stop cleanly");
      port = await start(exe);
    }
    const admin = { port, user: "admin", password };
    const reader = {
      port,
      user: "storefront",
      password: randomBytes(32).toString("hex"),
    };
    const run = await connect(admin);
    try {
      const initial = await run(pickupMigration);
      const repeated = await run(pickupMigration);
      if (
        !initial.applied ||
        repeated.applied ||
        initial.migration.commit_seq !== repeated.migration.commit_seq
      )
        throw Error("Unexpected migration state");
      await run({ op: "user", user: reader.user, password: reader.password });
      for (const [table, read] of [
        [
          "market.products",
          ["id", "sku", "name", "price", "specs", "pickup_days"],
        ],
        ["market.warehouses", ["id", "city"]],
        ["market.stock", ["id", "productid", "warehouseid", "available"]],
      ]) {
        await run({ op: "grant", user: reader.user, scope: table, level: "r" });
        await run({
          op: "set_columns",
          user: reader.user,
          table,
          read,
          write: [],
        });
      }
    } finally {
      await run({ op: "logout" });
    }
    const site = await startStorefront(reader);
    try {
      await visit(site, reader, admin);
    } finally {
      await site.close();
    }
  } finally {
    if (child?.pid && child.exitCode === null && child.signalCode === null) {
      const ended = once(child, "exit");
      child.stdin.end("shutdown\n");
      const limit = setTimeout(() => child.kill(), 10000);
      try {
        await ended;
      } finally {
        clearTimeout(limit);
      }
    }
    if (
      dirname(realpathSync(tmp)) === root &&
      tmp.startsWith(join(root, "pulse-storefront-"))
    )
      rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  await withDemo(process.argv[2], running);
