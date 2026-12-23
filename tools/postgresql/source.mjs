import pg from "pg";

export async function connectSource(uri, expectedHost, expectedDatabase) {
  const url = new URL(uri);
  const database = decodeURIComponent(url.pathname.slice(1));
  if (
    !["postgresql:", "postgres:"].includes(url.protocol) ||
    !url.username ||
    !url.password ||
    !database ||
    !url.hostname ||
    url.hostname !== expectedHost ||
    database !== expectedDatabase ||
    !/^[a-z0-9.-]+$/i.test(url.hostname)
  )
    throw new Error("source identity");
  // Only accept endpoint fields. URI parameters must not override certificate
  // checks, host, user, startup settings or database.
  const requireBinding = url.searchParams
    .getAll("channel_binding")
    .includes("require");
  let offered = false;
  const client = new pg.Client({
    host: url.hostname,
    port: Number(url.port || 5432),
    database,
    user: decodeURIComponent(url.username),
    password: async () => {
      if (requireBinding && !offered)
        throw new Error("channel binding required");
      return decodeURIComponent(url.password);
    },
    enableChannelBinding: true,
    ssl: { rejectUnauthorized: true, servername: url.hostname },
    application_name: "pulsedb_snapshot",
    connectionTimeoutMillis: 15000,
  });
  client.connection.once("authenticationSASL", (m) => {
    offered = m.mechanisms.includes("SCRAM-SHA-256-PLUS");
  });
  client.on("error", () => {}); // Never log a driver error containing connection details.
  try {
    await client.connect();
    if (requireBinding && !offered) throw new Error("channel binding required");
    const result = await client.query(
      "SELECT pg_catalog.current_database() AS db",
    );
    if (result.rows[0].db !== database) throw new Error("database mismatch");
    return client;
  } catch (e) {
    await client.end().catch(() => {});
    throw e;
  }
}

const quote = (name) => '"' + name.replaceAll('"', '""') + '"';
export async function snapshot(source, visit) {
  const run = async (sql) => (await source.query(sql)).rows;
  await run("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY");
  try {
    for (const setting of [
      "search_path = pg_catalog",
      "statement_timeout = '60s'",
      "lock_timeout = '5s'",
      "DateStyle = 'ISO, YMD'",
      "TimeZone = 'UTC'",
      "IntervalStyle = 'iso_8601'",
      "extra_float_digits = 3",
    ]) {
      await run("SET LOCAL " + setting);
    }
    const tables =
      await run(`SELECT n.nspname AS namespace, c.relname AS relation, c.oid::text AS oid,
        c.reltuples AS estimate, c.relkind AS kind, row_security_active(c.oid) AS restricted,
        has_table_privilege(c.oid,'SELECT') AS readable
      FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE c.relkind IN ('r','p','v','m','f','S')
      AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
      ORDER BY n.nspname,c.relname`);
    const columns = await run(`SELECT a.attrelid::text AS oid,a.attname AS name,
      t.typname AS type,tn.nspname AS origin,format_type(a.atttypid,a.atttypmod) AS declared,
      a.attnotnull AS required,a.atthasdef AS has_default,a.attidentity AS identity,
      a.attgenerated AS generated,coalesce(array_position(k.conkey,a.attnum),0) AS pk
      FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
      JOIN pg_namespace n ON n.oid=c.relnamespace
      JOIN pg_type t ON t.oid=a.atttypid JOIN pg_namespace tn ON tn.oid=t.typnamespace
      LEFT JOIN pg_constraint k ON k.conrelid=c.oid AND k.contype='p'
      WHERE c.relkind='r' AND a.attnum>0 AND NOT a.attisdropped
      AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
      ORDER BY a.attrelid,a.attnum`);
    // Keep planner estimates out of the saved import manifest.
    const estimates = new Map();
    for (const t of tables) {
      estimates.set(t.oid, Math.max(0, Math.round(Number(t.estimate))));
      delete t.estimate;
    }
    const base = new Map(
      tables
        .filter((t) => t.kind === "r")
        .map((t) => [t.oid, { ...t, columns: [] }]),
    );
    for (const c of columns) base.get(c.oid).columns.push(c);
    // ONLY avoids duplicates with inheritance. Physical partition leaves
    // are tables in their own right. Never execute source views.
    async function* pages(t) {
      const fields = t.columns.map((c, i) => {
        const id = quote(c.name);
        const value =
          c.origin === "pg_catalog" && c.type === "bytea"
            ? "encode(" + id + ",'base64')"
            : id + "::text";
        return value + " AS c" + i;
      });
      const name = quote(t.namespace) + "." + quote(t.relation);
      await run(
        "DECLARE pulse_rows NO SCROLL CURSOR FOR SELECT " +
          (fields.join(",") || "1 AS dummy") +
          " FROM ONLY " +
          name,
      );
      let count = 16;
      for (;;) {
        const rows = await run("FETCH FORWARD " + count + " FROM pulse_rows");
        if (!rows.length) break;
        const size = Buffer.byteLength(JSON.stringify(rows));
        count = Math.max(
          1,
          Math.min(128, Math.floor((524288 * rows.length) / Math.max(1, size))),
        );
        yield rows;
      }
      await run("CLOSE pulse_rows");
    }
    return await visit([...base.values()], pages, tables, estimates);
  } finally {
    await run("ROLLBACK");
  }
}
