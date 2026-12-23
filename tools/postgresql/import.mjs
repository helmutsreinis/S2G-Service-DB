import { readFileSync } from "node:fs";
import { createPool } from "../../drivers/node/index.mjs";
import { main } from "./inspect.mjs";
import { verify } from "./verify.mjs";
import { copy } from "./copy.mjs";

const verifyOnly = process.argv.length === 4 && process.argv[3] === "--verify";
const existing = process.argv.length === 4 && process.argv[3] === "--existing";
if (!verifyOnly && !existing && process.argv.length !== 3)
  throw new Error("Supply one target database name and optional --verify");
function pool() {
  return createPool({
    port: Number(process.env.PULSE_TARGET_PORT),
    certificate: readFileSync(process.env.PULSE_TARGET_CERT),
    user: process.env.PULSE_TARGET_USER,
    password: process.env.PULSE_TARGET_PASSWORD,
    size: 1,
    losslessNumbers: true,
    timeout: 60000,
  });
}
if (verifyOnly) {
  let target;
  try {
    target = pool();
    console.log(JSON.stringify(await verify(target, process.argv[2])));
  } catch {
    console.error("Target verification failed");
    process.exitCode = 1;
  } finally {
    target?.close();
  }
} else
  await main("copy", async (source) => {
    const target = pool();
    try {
      const result = await copy(
        source,
        target,
        process.argv[2],
        process.env.PULSE_PROGRESS === "1"
          ? (s) => console.error(JSON.stringify(s))
          : undefined,
        existing,
      );
      if (process.env.PULSE_PROGRESS === "1")
        console.error(JSON.stringify({ stage: "verify", rows: result.rows }));
      await verify(target, process.argv[2]);
      return result;
    } finally {
      target.close();
    }
  });
