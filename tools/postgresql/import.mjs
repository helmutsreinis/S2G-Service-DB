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
      const progress = ({ source, target, ...counts }) => {
        if (process.env.PULSE_PROGRESS !== "1") return;
        const names = process.env.PULSE_PROGRESS_NAMES === "1";
        console.error(JSON.stringify(names ? { ...counts, source, target } : counts));
      };
      const result = await copy(
        source,
        target,
        process.argv[2],
        progress,
        existing,
      );
      await verify(target, process.argv[2], progress);
      return result;
    } finally {
      target.close();
    }
  });
