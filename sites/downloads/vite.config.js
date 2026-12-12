import { defineConfig } from "vite";
import { platforms, repository } from "./src/catalog.js";

const escape = (value) => String(value).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll('"', "&quot;");
function packageLink(item) {
  const main = `<a href="${escape(item.url)}">${escape(item.title)} · ${escape(item.version)} · ${escape(item.format)}</a>`;
  const portable = item.portable
    ? ` · <a href="${escape(item.portable.url)}">便携版（${escape(item.portable.format)}）</a>`
    : "";
  return `<li>${main}${portable} — ${escape(item.description)}</li>`;
}
const platformLinks = platforms.map((platform) => `<li><strong>${escape(platform.name)}</strong><ul>${platform.packages.map(packageLink).join("")}</ul>${platform.note ? `<p>${escape(platform.note)}</p>` : ""}${platform.testNote ? `<p>${escape(platform.testNote)}</p>` : ""}</li>`).join("");
const staticContent = `<main class="static-content"><h1>PiuLink：远程桌面与游戏串流</h1>
<p>PiuLink 是兼容 Moonlight 的跨平台远程桌面与游戏串流工具。Windows 被控端使用独立的 Rust 串流引擎。用手机、平板、电视或另一台电脑连接自己的电脑，访问桌面和应用，也可以使用键鼠、触控或手柄。</p>
<p>Windows 整合版包含控制端和被控端。Android、iOS / iPadOS、鸿蒙、macOS 和 Linux 提供相应客户端或安装包。具体功能与测试范围因平台和版本而异。</p>
<h2>安装与连接</h2><ol><li>在要分享桌面的电脑上安装并打开 PiuLink 被控端。</li><li>在另一台设备上安装相应控制端，建议先连接同一局域网。</li><li>在控制端发现或添加电脑，在被控端确认配对后打开桌面。</li></ol>
<p>异地连接依赖网络可达性；直连邀请属于实验功能，PiuLink 不提供音视频中转。iOS 和鸿蒙安装包需自行签名，macOS 版本未签名或公证；相关真机验证范围见下载说明。</p>
<p><a href="./help/beginners.html">中文安装指南</a> · <a href="./help/beginners-en.html">English installation guide</a> · <a href="./help/about-en.html">About PiuLink in English</a></p>
<h2 id="downloads">下载 PiuLink</h2><p>网速慢？<a href="https://pan.quark.cn/s/90799fc7723a">前往夸克网盘下载安装包</a>。网盘提供安装包归档，请优先选择适合设备的最新版本。</p><p>以下是 GitHub 发布包的直接下载链接；启用 JavaScript 后可使用平台选择、CDN 下载与校验。</p><ul>${platformLinks}</ul><p><a href="${repository}/releases">全部版本与校验信息</a> · <a href="${repository}">GitHub 源码</a> · <a href="https://blog.atipiu.org/community/">QQ 社群与问题反馈</a></p></main>`;

let buildBase = '/';
export default defineConfig({
  publicDir: "static",
  plugins: [{
    name: "static-search-content",
    configResolved(config) { buildBase = config.base; },
    transformIndexHtml(html) { return html.replace("<!-- STATIC_CONTENT -->", staticContent); },
    generateBundle() {
      if (buildBase !== '/piulink/') return;
      const pages = ['', 'help/beginners.html', 'help/beginners-en.html', 'help/about-en.html'];
      this.emitFile({ type: 'asset', fileName: 'sitemap.xml', source: `<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${pages.map(path => `<url><loc>https://blog.atipiu.org/piulink/${path}</loc></url>`).join('')}</urlset>` });
    },
  }],
});
