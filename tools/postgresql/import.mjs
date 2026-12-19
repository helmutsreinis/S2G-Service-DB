import { readFileSync } from "node:fs";
import { createPool } from "../../drivers/node/index.mjs";
import { main } from "./inspect.mjs";
import { copy } from "./copy.mjs";

if (process.argv.length !== 3)
  throw new Error("Supply one new target database name");
await main("copy", async (source) => {
  const target = createPool({
    port: Number(process.env.PULSE_TARGET_PORT),
    certificate: readFileSync(process.env.PULSE_TARGET_CERT),
    user: process.env.PULSE_TARGET_USER,
    password: process.env.PULSE_TARGET_PASSWORD,
    size: 1,
    timeout: 60000,
  });
  try {
    return await copy(source, target, process.argv[2]);
  } finally {
    target.close();
  }
});
