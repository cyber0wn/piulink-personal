import { useEffect, useState } from "react";

const feed = import.meta.env.DEV
  ? import.meta.env.BASE_URL + "announcements.json"
  : "https://atipiu.github.io/PiuLink-Community/announcements.json";

const dismissalKey = "piulink.dismissed-announcements";
const maxDismissals = 32;

function readDismissed() {
  try {
    const saved = JSON.parse(localStorage.getItem(dismissalKey));
    return Array.isArray(saved) ? saved.filter(key => typeof key === "string").slice(-maxDismissals) : [];
  } catch {
    return [];
  }
}

export function Announcements({ onDismiss }) {
  const [items, setItems] = useState([]);
  const [dismissed, setDismissed] = useState(readDismissed);
  useEffect(() => {
    const request = new AbortController();
    const timeout = setTimeout(() => request.abort(), 5000);
    fetch(feed, { cache: "no-cache", credentials: "omit", redirect: "error", signal: request.signal })
      .then(response => {
        if (!response.ok) throw new Error("Announcement feed unavailable");
        return response.arrayBuffer();
      })
      .then(bytes => {
        if (bytes.byteLength > 16384) return;
        const data = JSON.parse(new TextDecoder().decode(bytes));
        if (data?.version !== 1 || !Array.isArray(data.items)) return;
        setItems(data.items.slice(0, 3).filter(item =>
          typeof item?.title === "string" && item.title.trim() && item.title.length <= 100 &&
          typeof item.body === "string" && item.body.trim() && item.body.length <= 600
        ).map(({ title, body }) => ({
          title,
          body,
          key: JSON.stringify([title.trim(), body.trim()]),
        })));
      })
      .catch(() => {})
      .finally(() => clearTimeout(timeout));
    return () => {
      clearTimeout(timeout);
      request.abort();
    };
  }, []);
  const visible = items.filter(item => !dismissed.includes(item.key));
  if (visible.length === 0) return null;

  function close() {
    const keys = [...new Set([...readDismissed(), ...dismissed, ...visible.map(item => item.key)])];
    const recent = keys.slice(-maxDismissals);
    setDismissed(recent);
    try {
      localStorage.setItem(dismissalKey, JSON.stringify(recent));
    } catch {
      // The current page can still dismiss announcements when storage is blocked.
    }
    onDismiss();
  }

  return (
    <aside className="wrap site-announcements" aria-labelledby="announcements-title" aria-live="polite">
      <div className="announcement-card">
        <h2 id="announcements-title">公告</h2>
        <ul>
          {visible.map(({ title, body, key }, index) => (
            <li key={key + index}><h3>{title}</h3><p>{body}</p></li>
          ))}
        </ul>
        <button className="announcement-close" type="button" aria-label="关闭公告" onClick={close}>
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.75" aria-hidden="true">
            <path d="m6 6 12 12M18 6 6 18" strokeLinecap="round" />
          </svg>
        </button>
      </div>
    </aside>
  );
}
