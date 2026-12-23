import { main, inspect } from "./inspect.mjs";
const mode = process.argv[2] ?? "inspect";
if (!["inspect", "scan"].includes(mode))
  throw new Error("Expected inspect or scan");
await main(mode, (db) =>
  inspect(db, mode === "scan", process.env.PULSE_MAPPING === "1"),
);
