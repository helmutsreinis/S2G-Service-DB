import { provision } from "./checkout.mjs";
import { randomBytes } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  mkdirSync,
  readFileSync,
  mkdtempSync,
  realpathSync,
  rmSync,
} from "node:fs";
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

export async function withDemo(
  executable,
  visit,
  bootstrapExecutable,
  maintenance = false,
) {
  const exe = resolve(executable || "target/release/pulsedb");
  const password = randomBytes(32).toString("hex");
  const root = realpathSync(tmpdir());
  const tmp = mkdtempSync(join(root, "pulse-storefront-"));
  const dir = join(tmp, "market");
  const env = { PATH: "" };
  if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
  let child, nativePort;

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
        once(lines, "line").then(([line]) => JSON.parse(line)),
        once(child, "exit").then(() => {
          throw Error("Server stopped before startup.");
        }),
        new Promise((_, reject) =>
          setTimeout(() => reject(Error("Startup timeout")), 20000).unref(),
        ),
      ]);
      if (!/^127\.0\.0\.1:\d+$/.test(address.http))
        throw Error("Expected loopback listener.");
      nativePort = Number(address.native.split(":")[1]);
      return Number(address.http.split(":")[1]);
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
    const cashier = {
      user: "cashier",
      password: randomBytes(32).toString("hex"),
    };
    const writer = () => ({
      ...cashier,
      port: nativePort,
      certificate: readFileSync(join(dir, "server.der")),
    });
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
      await provision(run, cashier);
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
      // Seed reclaimable history before enabling automatic maintenance.
      if (maintenance) {
        for (let i = 0; i < 2; i++) {
          await run({
            op: "update",
            table: "market.stock",
            id: 4,
            row: { available: 20 },
          });
          await run({ op: "checkpoint" });
        }
      }
    } finally {
      await run({ op: "logout" });
    }
    if (maintenance) {
      const ended = once(child, "exit");
      child.stdin.end("shutdown\n");
      if ((await ended)[0] !== 0) throw Error("Setup shutdown failed");
      env.PULSE_AUTO_CHECKPOINT_BYTES = "4096";
      env.PULSE_AUTO_RECLAIM = "generations";
      env.PULSE_AUDIT_EXPORT_DIR = join(tmp, "archive");
      mkdirSync(env.PULSE_AUDIT_EXPORT_DIR);
      admin.port = reader.port = await start(exe);
    }
    async function crashAndRestart() {
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      await exited;
      admin.port = reader.port = await start(exe);
      return writer();
    }
    const site = await startStorefront(reader, 0, writer());
    try {
      await visit(site, reader, admin, writer(), crashAndRestart);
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
