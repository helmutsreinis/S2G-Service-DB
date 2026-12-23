// Build the Windows multi-resolution icon from the same vector as the editor.
// Run with Node after installing the management UI's development dependencies.
import { createRequire } from "node:module";
import { readFile, writeFile } from "node:fs/promises";
const require = createRequire(
  new URL("../ui/management/package.json", import.meta.url),
);
const { chromium } = require("playwright-core");
const svg = await readFile(
  new URL("../ui/management/flash.svg", import.meta.url),
  "utf8",
);
const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
const browser = await chromium.launch({
  channel: process.env.BROWSER_CHANNEL || "chrome",
});
try {
  const page = await browser.newPage();
  const header = Buffer.alloc(6 + 16 * sizes.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(sizes.length, 4);
  const parts = [header];
  let offset = header.length;
  for (const [index, size] of sizes.entries()) {
    await page.setViewportSize({ width: size, height: size });
    await page.setContent(
      "<style>body{margin:0}svg{display:block;width:100%}</style>" + svg,
    );
    const png = await page.screenshot({ omitBackground: true });
    const i = 6 + index * 16;
    header[i] = header[i + 1] = size % 256;
    header.writeUInt16LE(1, i + 4);
    header.writeUInt16LE(32, i + 6);
    header.writeUInt32LE(png.length, i + 8);
    header.writeUInt32LE(offset, i + 12);
    offset += png.length;
    parts.push(png);
  }
  await writeFile(
    new URL("../ui/desktop/flash.ico", import.meta.url),
    Buffer.concat(parts),
  );
} finally {
  await browser.close();
}
