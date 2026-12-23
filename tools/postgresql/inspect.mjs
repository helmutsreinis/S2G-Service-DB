import { connectSource, snapshot } from "./source.mjs";
import { mapping } from "./copy.mjs";
export async function inspect(source, readRows = false, preview = false) {
  return snapshot(source, async (tables, pages, relations) => {
    const stats = {
      relations: {},
      tables: tables.length,
      columns: 0,
      types: {},
      noPrimaryKey: 0,
      compositeKeys: 0,
      restricted: 0,
      unreadable: 0,
    };
    if (preview)
      stats.mapping = mapping(tables).map((t) => ({
        source: t.namespace + "." + t.relation,
        target: t.target,
        columns: t.columns.length,
        key: t.pk,
        readable: t.readable && !t.restricted,
        asText: t.columns.filter(
          (c) =>
            c.storage === "text" &&
            !(c.origin === "pg_catalog" && c.type === "text"),
        ).length,
      }));
    for (const t of relations)
      stats.relations[t.kind] = (stats.relations[t.kind] || 0) + 1;
    if (readRows)
      Object.assign(stats, {
        scanned: 0,
        empty: 0,
        rows: 0,
        bytes: 0,
        maxRowBytes: 0,
        overLimit: 0,
      });
    for (const t of tables) {
      const keys = t.columns.filter((c) => c.pk > 0).length;
      stats.noPrimaryKey += Number(!keys);
      stats.compositeKeys += Number(keys > 1);
      stats.restricted += Number(t.restricted);
      stats.columns += t.columns.length;
      for (const c of t.columns) {
        const type = c.origin === "pg_catalog" ? c.type : "custom";
        stats.types[type] = (stats.types[type] || 0) + 1;
      }
      if (!t.readable) {
        stats.unreadable++;
        continue;
      }
      if (!readRows) continue;
      let n = 0;
      for await (const rows of pages(t)) {
        for (const row of rows) {
          const size = Buffer.byteLength(JSON.stringify(row));
          stats.maxRowBytes = Math.max(stats.maxRowBytes, size);
          stats.bytes += size;
          stats.overLimit += Number(size > 3 * 1024 * 1024);
          n++;
        }
      }
      stats.rows += n;
      stats.scanned++;
      if (!n) stats.empty++;
    }
    return stats;
  });
}
export async function main(mode, action) {
  let db,
    phase = "connect";
  try {
    db = await connectSource(
      process.env.PULSE_PG_URL,
      process.env.PULSE_PG_HOST,
      process.env.PULSE_PG_DATABASE,
    );
    phase = mode;
    console.log(JSON.stringify(await action(db)));
  } catch (e) {
    const code = /^[A-Z0-9_]{2,40}$/.test(e.code || "") ? e.code : "FAILED";
    console.error(JSON.stringify({ phase, code }));
    process.exitCode = 1;
  } finally {
    if (db) await db.end().catch(() => {});
  }
}
