// Use --refresh after uploading a new package to GitHub Releases.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { platforms, repository } from "../src/catalog.js";
import { recommendDevice } from "../src/device.js";

const path = new URL("../src/release-integrity.json", import.meta.url);
const refresh = process.argv.includes("--refresh");
const integrity = JSON.parse(readFileSync(path, "utf8"));
const files = platforms.flatMap(({ packages }) =>
  packages.flatMap(item => [item, item.portable, item.standard].filter(Boolean)));
files.push(recommendDevice("Mozilla/5.0 (X11; Linux)", 0).file);
const releases = new Map();
const result = {};
for (const { url, bytes } of files) {
  assert(url.startsWith(repository + "/releases/download/"), url);
  if (refresh) {
    const [tag, name] = url.split("/").slice(-2);
    if (!releases.has(tag)) {
      const data = execFileSync("gh", ["release", "view", tag, "--repo", "ATIpiu/PiuLink-Community",
        "--json", "isDraft,assets"], { encoding: "utf8" });
      const release = JSON.parse(data);
      assert(!release.isDraft, tag);
      releases.set(tag, release.assets);
    }
    const asset = releases.get(tag).find(entry => entry.name === name);
    assert.equal(asset?.size, bytes, name);
    assert.match(asset.digest, /^sha256:[0-9a-f]{64}$/);
    result[url] = "sha256-" + Buffer.from(asset.digest.slice(7), "hex").toString("base64");
  } else {
    assert.match(integrity[url] ?? "", /^sha256-[A-Za-z0-9+/]{43}=$/, url);
  }
}
if (refresh) writeFileSync(path, JSON.stringify(result, Object.keys(result).sort(), 2) + "\n");
else assert.deepEqual(Object.keys(integrity).sort(), [...new Set(files.map(f => f.url))].sort());
console.log("Verified download catalog entries:", files.length);
