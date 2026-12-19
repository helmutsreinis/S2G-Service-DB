// Launcher: creates a disposable store, migrates it, provisions accounts,
// seeds synthetic data, registers the payment webhook and starts the payment
// receiver and the site. Everything listens on loopback and is deleted on exit.
//
//   node examples/shop/launch.mjs target/release/pulsedb[.exe]
//
// Optional environment: SHOP_PORT (site port), SHOP_MAINTENANCE=1 (automatic
// checkpoint rotation and reclamation), SHOP_AUDIT_EXPORT=1 (continuous audit
// export), SHOP_OPS_DETAIL=1 (per-delivery list on the ops page, which needs
// an administrator session), SHOP_CHECKOUT=transaction (the original
// multi-request checkout), PULSE_TLS_CERT_DER and PULSE_TLS_KEY_DER (paths to
// a stable server identity). No passwords are read or printed: each run generates its own and
// hands them to child processes through the environment only.
import { randomBytes } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { createAdmin, createResilientPool } from "./db.mjs";
import { migrate, provision, saveHook, seed } from "./schema.mjs";
import { startPaymentReceiver } from "./payments.mjs";
import { startShop } from "./server.mjs";

const secret = () => randomBytes(32).toString("hex");

export async function withShop(
  executable,
  {
    maintenance = false,
    auditExport = false,
    checkpointBytes = 65536,
    sitePort = 0,
    opsDetail = false,
    tlsIdentity,
    hook = {},
    site: siteOptions = {},
    poolOptions = {},
    log = () => {},
  } = {},
  visit,
) {
  const exe = resolve(executable || "target/release/pulsedb");
  const root = realpathSync(tmpdir());
  const tmp = mkdtempSync(join(root, "pulse-shop-"));
  const dir = join(tmp, "store");
  const passwords = {
    admin: secret(),
    catalog: secret(),
    checkout: secret(),
    payments: secret(),
    ops: secret(),
  };
  const hookKey = secret();
  const baseEnv = { PATH: "" };
  if (process.platform === "win32")
    baseEnv.SystemRoot = process.env.SystemRoot;
  let child, ports, receiver, site;
  let up = false;
  const pools = [];
  const timings = { starts: [] };

  // The current native port and certificate. Called again after each restart.
  // Never touch server.der while PulseDB is starting: since 4023056 it
  // replaces the file by rename, and on Windows that fails with "Access is
  // denied" (and the server exits) if anyone has the file open.
  const endpoint = () => {
    if (!ports || !up) throw Error("PulseDB is not running");
    return {
      port: ports.native,
      certificate: readFileSync(join(dir, "server.der")),
    };
  };
  const pool = (role, extra = {}) => {
    const p = createResilientPool({
      endpoint,
      user: "shop_" + role,
      password: passwords[role],
      ...poolOptions,
      ...extra,
    });
    pools.push(p);
    return p;
  };
  const admin = createAdmin({
    httpPort: () => {
      if (!ports) throw Error("PulseDB is not running");
      return ports.http;
    },
    password: passwords.admin,
  });

  async function start() {
    for (let attempt = 1; ; attempt++) {
      try {
        return await startOnce();
      } catch (error) {
        // Another reader of server.der (a second process, a virus scanner)
        // can still make startup fail. Try again a few times.
        if (attempt >= 5 || !/stopped before startup/.test(error.message))
          throw error;
        timings.startRetries = (timings.startRetries ?? 0) + 1;
        await new Promise((r) => setTimeout(r, 50 * attempt));
      }
    }
  }
  async function startOnce() {
    const began = performance.now();
    const env = {
      ...baseEnv,
      PULSE_SHUTDOWN_STDIN: "1",
      PULSE_FIXTURE_ADDR: receiver.address,
      PULSE_HOOK_KEY: hookKey,
    };
    if (maintenance) {
      env.PULSE_AUTO_CHECKPOINT_BYTES = String(checkpointBytes);
      env.PULSE_AUTO_RECLAIM = "generations";
    }
    if (auditExport) env.PULSE_AUDIT_EXPORT_DIR = join(tmp, "audit-archive");
    // Optional stable identity (paths to DER files kept outside the store):
    // the certificate then survives restarts and pools need no re-pinning.
    if (tlsIdentity) {
      env.PULSE_TLS_CERT_DER = tlsIdentity.cert;
      env.PULSE_TLS_KEY_DER = tlsIdentity.key;
    }
    // Reuse the first ports so only the certificate changes across restarts.
    const args = ["serve", dir];
    if (ports) args.push(String(ports.native), String(ports.http));
    child = spawn(exe, args, {
      env,
      windowsHide: true,
      stdio: ["pipe", "pipe", "inherit"],
    });
    const mine = child;
    const lines = createInterface({ input: child.stdout });
    const address = await Promise.race([
      once(lines, "line").then(([line]) => JSON.parse(line)),
      once(child, "exit").then(() => {
        throw Error("PulseDB stopped before startup.");
      }),
      new Promise((_, reject) =>
        setTimeout(() => reject(Error("Startup timeout")), 30000).unref(),
      ),
    ]);
    lines.on("line", () => {});
    if (
      !/^127\.0\.0\.1:\d+$/.test(address.http) ||
      !/^127\.0\.0\.1:\d+$/.test(address.native)
    )
      throw Error("Expected loopback listeners.");
    if (address.fixture !== true) throw Error("Webhook fixture is not enabled.");
    if (child === mine)
      ports = {
        native: Number(address.native.split(":")[1]),
        http: Number(address.http.split(":")[1]),
      };
    timings.starts.push(Math.round(performance.now() - began));
    up = true;
    return ports;
  }
  const alive = () =>
    child?.pid && child.exitCode === null && child.signalCode === null;
  async function stop({ kill = false } = {}) {
    up = false;
    if (!alive()) return;
    const ended = once(child, "exit");
    if (kill) child.kill("SIGKILL");
    else {
      child.stdin.end("shutdown\n");
      const limit = setTimeout(() => child.kill("SIGKILL"), 60000);
      ended.finally(() => clearTimeout(limit));
    }
    const [code] = await ended;
    if (!kill && code !== 0) throw Error("PulseDB did not stop cleanly");
  }
  async function restart({ kill = false, downMs = 0 } = {}) {
    await stop({ kill });
    if (downMs) await new Promise((r) => setTimeout(r, downMs));
    return start();
  }

  try {
    execFileSync(exe, ["init", dir], {
      env: { ...baseEnv, PULSE_PASSWORD: passwords.admin },
      windowsHide: true,
    });
    if (auditExport) mkdirSync(join(tmp, "audit-archive"));
    // The receiver must exist first: PulseDB reads its address at startup.
    receiver = await startPaymentReceiver({
      key: hookKey,
      // Fail fast: PulseDB waits for in-flight webhook attempts when it shuts
      // down, and this callback needs PulseDB. A long reconnect wait here
      // would hold the shutdown. The delivery is retried after the restart.
      db: pool("payments", { size: 2, reconnectMs: 150 }),
      log,
    });
    await start();

    const migrated = await migrate(admin);
    const users = await provision(admin, passwords);
    const seeded = await seed(admin);
    await saveHook(admin, hook);
    log(
      `migrations ${migrated.map((m) => m.migration.version).join(",")}; ${seeded} seed rows`,
    );

    const dbs = {
      catalog: pool("catalog"),
      checkout: pool("checkout"),
      ops: pool("ops", { size: 2 }),
    };
    // Sign in before taking traffic: each login costs one Argon2id check.
    await Promise.all(Object.values(dbs).map((db) => db.ready()));
    site = await startShop({
      catalogDb: dbs.catalog,
      checkoutDb: dbs.checkout,
      opsDb: dbs.ops,
      // The site holds no administrator session unless detail is asked for.
      admin: opsDetail ? admin : undefined,
      receiver,
      port: sitePort,
      log,
      ...siteOptions,
    });
    return await visit({
      url: site.url,
      site,
      admin,
      receiver,
      dbs,
      users,
      passwords,
      endpoint,
      pool,
      restart,
      stop,
      start,
      timings,
      dir,
      tmp,
      ports: () => ({ ...ports }),
    });
  } finally {
    await site?.close().catch(() => {});
    await admin.logout().catch(() => {});
    for (const p of pools) p.close();
    await receiver?.close().catch(() => {});
    await stop().catch(() => child?.kill("SIGKILL"));
    if (
      dirname(realpathSync(tmp)) === root &&
      tmp.startsWith(join(root, "pulse-shop-"))
    )
      rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
  }
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const flag = (name) => process.env[name] === "1";
  await withShop(
    process.argv[2],
    {
      sitePort: Number(process.env.SHOP_PORT) || 0,
      maintenance: flag("SHOP_MAINTENANCE"),
      opsDetail: flag("SHOP_OPS_DETAIL"),
      tlsIdentity:
        process.env.PULSE_TLS_CERT_DER && process.env.PULSE_TLS_KEY_DER
          ? {
              cert: process.env.PULSE_TLS_CERT_DER,
              key: process.env.PULSE_TLS_KEY_DER,
            }
          : undefined,
      site: process.env.SHOP_CHECKOUT
        ? { checkoutOptions: { mode: process.env.SHOP_CHECKOUT } }
        : {},
      auditExport: flag("SHOP_AUDIT_EXPORT"),
      log: (line) => console.log("[shop] " + line),
    },
    ({ url }) => {
      console.log("Shop open at " + url);
      console.log("Ops page at  " + url + "/ops");
      console.log("Press Ctrl+C to stop and delete the disposable store.");
      return new Promise((done) => {
        process.once("SIGINT", done);
        process.once("SIGTERM", done);
      });
    },
  );
}
