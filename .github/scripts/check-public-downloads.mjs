import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";

const src = resolve("sites/downloads/src");
const { platforms } = await import(pathToFileURL(resolve(src, "catalog.js")));
const pins = JSON.parse(await readFile(resolve(src, "release-integrity.json"), "utf8"));
const browser = await chromium.launch({ channel: "chrome" });
try {
  for (const base of ["https://blog.atipiu.org/piulink/", "https://atipiu.github.io/PiuLink-Community/"]) {
    const page = await browser.newPage({ acceptDownloads: true, reducedMotion: "reduce" });
    for (const id of ["windows", "android"]) {
      await page.goto(base + "?platform=" + id + "#downloads", { waitUntil: "domcontentloaded" });
      const rows = page.locator("#panel-" + id + " .package-row");
      for (const [index, item] of platforms.find(platform => platform.id === id).packages.entries()) {
        const row = rows.nth(index);
        for (const file of [item, item.standard].filter(Boolean)) {
          if (item.standard) await row.locator("select").selectOption(file === item ? "default" : "alternate");
          const link = row.locator(".file-link");
          assert.equal(await row.locator(".download-origin").getAttribute("href"), file.url);
          assert.equal(await link.getAttribute("href"), "https://gh-proxy.org/" + file.url);
          // The two sites share their release assets. Download each binary once via the blog.
          if (base.includes("blog.atipiu.org")) {
            const pending = page.waitForEvent("download", { timeout: 300000 });
            await link.click();
            const download = await pending;
            assert.equal(download.suggestedFilename(), file.url.split("/").at(-1));
            const hash = createHash("sha256");
            let bytes = 0;
            for await (const chunk of createReadStream(await download.path())) {
              bytes += chunk.length;
              hash.update(chunk);
            }
            assert.equal(bytes, file.bytes);
            assert.equal("sha256-" + hash.digest("base64"), pins[file.url]);
            console.log(download.suggestedFilename(), bytes, download.url().startsWith("blob:") ? "CDN verified" : "GitHub fallback verified");
            await download.delete();
          }
        }
      }
    }
    console.log(base, "all Windows and Android download links matched");
    await page.close();
  }
} finally {
  await browser.close();
}
