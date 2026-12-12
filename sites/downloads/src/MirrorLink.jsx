import React, { useRef, useState } from "react";
import integrity from "./release-integrity.json";
import { mirrorUrl, useMirrors } from "./mirrors.jsx";

export function MirrorLink({ file, children, ...props }) {
  const [message, setMessage] = useState("");
  const active = useRef(false);
  const { activeMirror, fallbackOrder } = useMirrors();
  const origin = file.url;
  const checksum = integrity[origin];
  const href =
    checksum && !activeMirror.direct ? mirrorUrl(activeMirror, origin) : origin;

  async function downloadWithMirror(candidate, controller) {
    let idleTimer;
    const resetIdleTimer = () => {
      clearTimeout(idleTimer);
      idleTimer = setTimeout(() => controller.abort(), 90000);
    };
    try {
      resetIdleTimer();
      const response = await fetch(mirrorUrl(candidate, origin), {
        credentials: "omit",
        referrerPolicy: "no-referrer",
        signal: controller.signal,
      });
      if (!response.ok || !response.body) {
        throw new Error("mirror unavailable");
      }
      const reader = response.body.getReader();
      const bytes = new Uint8Array(file.bytes);
      const startedAt = performance.now();
      let received = 0;
      let lastPercent = -1;
      let lastStatusAt = 0;
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!value.length) continue;
        resetIdleTimer();
        if (received + value.length > bytes.length) {
          throw new Error("unexpected download size");
        }
        bytes.set(value, received);
        received += value.length;
        const now = performance.now();
        const percent = Math.floor((received * 100) / bytes.length);
        const elapsedMs = now - startedAt;
        if (percent !== lastPercent || now - lastStatusAt >= 500) {
          const speedText =
            elapsedMs >= 400
              ? ` · ${(received / 1048576 / (elapsedMs / 1000)).toFixed(1)} MB/s`
              : "";
          setMessage(`正在通过 ${candidate.name} 下载 ${percent}%${speedText}`);
          lastPercent = percent;
          lastStatusAt = now;
        }
      }
      clearTimeout(idleTimer);
      if (received !== bytes.length) {
        throw new Error("incomplete download");
      }
      setMessage(`正在校验 ${candidate.name} 文件…`);
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      if ("sha256-" + btoa(String.fromCharCode(...digest)) !== checksum) {
        throw new Error("checksum mismatch");
      }
      const blob = new Blob([bytes], { type: "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = decodeURIComponent(origin.slice(origin.lastIndexOf("/") + 1));
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 60000);
      setMessage(`已通过 ${candidate.name} 完成校验，已交给浏览器下载。`);
    } finally {
      clearTimeout(idleTimer);
    }
  }

  async function download(event) {
    if (
      !checksum ||
      activeMirror.direct ||
      event.button !== 0 ||
      event.ctrlKey ||
      event.metaKey ||
      event.shiftKey ||
      event.altKey
    ) {
      return;
    }
    event.preventDefault();
    if (active.current) return;
    active.current = true;
    const candidates = fallbackOrder(activeMirror)
      .filter((m) => !m.direct)
      .slice(0, 3);
    try {
      for (let i = 0; i < candidates.length; i++) {
        const candidate = candidates[i];
        const controller = new AbortController();
        setMessage(`正在连接 ${candidate.name}…`);
        try {
          await downloadWithMirror(candidate, controller);
          return;
        } catch {
          controller.abort();
          const next = candidates[i + 1];
          if (next) {
            setMessage(`${candidate.name} 不可用，正在切换至 ${next.name}…`);
          }
        }
      }
      setMessage("加速镜像未完成或校验失败，已切换至 GitHub 原始下载。");
      window.location.assign(origin);
    } finally {
      active.current = false;
    }
  }

  return (
    <span className="download-route">
      <a
        {...props}
        href={href}
        onClick={download}
        referrerPolicy="no-referrer"
      >
        {children}
      </a>
      {checksum && !activeMirror.direct && (
        <a
          className="download-origin"
          href={origin}
          aria-label={file.format + " GitHub 原始下载"}
        >
          GitHub 原始下载
        </a>
      )}
      <small role="status" className="download-status">
        {message}
      </small>
    </span>
  );
}
