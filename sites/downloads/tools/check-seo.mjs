import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { platforms } from '../src/catalog.js';

const html = readFileSync(new URL('../dist/index.html', import.meta.url), 'utf8');
assert.match(html, /<link rel="canonical" href="https:\/\/blog\.atipiu\.org\/piulink\/"/);
assert.match(html, /<h1>PiuLink：远程桌面与游戏串流<\/h1>/);
assert.match(html, /兼容 Moonlight/);
assert.match(html, /安装与连接/);
assert.match(html, /"@type":"SoftwareApplication"/);
assert.doesNotMatch(html, /<meta[^>]+(?:noindex|nofollow)/i);
for (const platform of platforms) {
  assert.ok(html.includes(platform.name), platform.name);
  for (const item of platform.packages) {
    assert.ok(html.includes(item.url), item.url);
    if (item.portable) assert.ok(html.includes(item.portable.url), item.portable.url);
  }
}
for (const file of ['beginners.html', 'beginners-en.html', 'about-en.html']) {
  const doc = readFileSync(new URL('../dist/help/' + file, import.meta.url), 'utf8');
  assert.ok(doc.includes('https://blog.atipiu.org/piulink/help/' + file), file);
  assert.match(doc, /<h1>/);
}
console.log('SEO: raw HTML, canonical, product information, downloads and guides verified.');
