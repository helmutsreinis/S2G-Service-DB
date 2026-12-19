import { race } from "../tests/checkout.mjs";
for (let i = 0; i < 3; i++)
  for (const maintenance of [false, true])
    await race(process.argv[2], maintenance);
