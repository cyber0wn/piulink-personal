import assert from 'node:assert/strict';
import { platforms } from '../src/catalog.js';

for (const base of ['https://blog.atipiu.org/piulink/', 'https://atipiu.github.io/PiuLink-Community/']) {
  const response = await fetch(base, { headers: { 'user-agent': 'PiuLink-SEO-CI/1.0' }, signal: AbortSignal.timeout(30000) });
  assert.equal(response.status, 200, base);
  assert.ok(!/noindex/i.test(response.headers.get('x-robots-tag') || ''), base);
  const html = await response.text();
  assert.match(html, /<link rel="canonical" href="https:\/\/blog\.atipiu\.org\/piulink\/"/);
  assert.match(html, /<h1>PiuLink：远程桌面与游戏串流<\/h1>/);
  assert.match(html, /安装与连接/);
  for (const platform of platforms) for (const item of platform.packages) assert.ok(html.includes(item.url), `${base}: ${item.url}`);
  console.log('Live SEO verified:', base);
}
