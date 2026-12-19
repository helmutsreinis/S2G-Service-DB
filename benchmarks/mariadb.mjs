// Emit a one-connection SQL workload only. No driver, credentials or network.
// Pipe into the MariaDB CLI using an empty, disposable benchmark schema.
import {randomBytes} from "node:crypto";
import {strict as assert} from "node:assert";
import {pathToFileURL} from "node:url";

export function workload() {
  const name = "pulse_trial_" + randomBytes(10).toString("hex");
  const rows = Array.from({length: 512}, (_, id) => id);
  const statements = [
    "SELECT VERSION(), @@innodb_flush_log_at_trx_commit, @@log_bin, @@sync_binlog;",
    "SHOW SESSION STATUS LIKE 'Ssl_cipher';",
    "SET SESSION autocommit=1;",
    `CREATE TABLE ${name} (id INT PRIMARY KEY, tag INT NOT NULL, body TEXT NOT NULL) ENGINE=InnoDB;`,
    `INSERT INTO ${name} (id, tag, body) VALUES ` +
      rows.map(id => `(${id}, 0, REPEAT('x', 256))`).join(",") + ";",
    ...rows.slice(0, 16).map(id => `SELECT * FROM ${name} WHERE id=${id};`),
    "SET @started = CURRENT_TIMESTAMP(6);",
    ...rows.map(id => `UPDATE ${name} SET tag=${id + 1} WHERE id=${id};`),
    "SET @us = TIMESTAMPDIFF(MICROSECOND, @started, CURRENT_TIMESTAMP(6));",
    `SELECT '${name}' AS trial_table, @us AS elapsed_us, 512000000 / NULLIF(@us, 0) AS updates_s, COUNT(*) AS verified FROM ${name} WHERE tag=id+1 AND OCTET_LENGTH(body)=256;`,
  ];
  assert.equal(statements.filter(s => s.startsWith("UPDATE ")).length, 512);
  assert.equal(statements.filter(s => s.startsWith("SELECT *")).length, 16);
  return statements.join("\n") + "\n";
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.stdout.write(workload());
}
