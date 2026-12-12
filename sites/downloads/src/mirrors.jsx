import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export const MIRRORS = [
  {
    id: "edgeone",
    name: "EdgeOne 加速",
    host: "edgeone.gh-proxy.org",
    prefix: "https://edgeone.gh-proxy.org/",
    verified: true,
  },
  {
    id: "hk",
    name: "香港加速",
    host: "hk.gh-proxy.org",
    prefix: "https://hk.gh-proxy.org/",
    verified: true,
  },
  {
    id: "cdn",
    name: "全球 CDN",
    host: "cdn.gh-proxy.org",
    prefix: "https://cdn.gh-proxy.org/",
    verified: true,
  },
  {
    id: "gh-proxy",
    name: "主加速镜像",
    host: "gh-proxy.org",
    prefix: "https://gh-proxy.org/",
    verified: true,
  },
  {
    id: "gh-proxy-com",
    name: "备用镜像 1",
    host: "gh-proxy.com",
    prefix: "https://gh-proxy.com/",
    verified: true,
  },
  {
    id: "fastgit",
    name: "备用镜像 2",
    host: "fastgit.cc",
    prefix: "https://fastgit.cc/",
    verified: true,
  },
  {
    id: "direct",
    name: "GitHub 直连",
    host: "github.com",
    prefix: "",
    verified: false,
    direct: true,
  },
];

const VERIFIED_MIRRORS = MIRRORS.filter((m) => m.verified);
const DIRECT_MIRROR = MIRRORS.find((m) => m.direct);

const PROBE_URL =
  "https://github.com/ATIpiu/PiuLink-Community/releases/download/windows-0.2.271/SHA256SUMS";
const PROBE_EXPECTED =
  "127d65acdae7bcad2d088a1a9a203ab9cfe971cd6a9ce96681a7d76ffacebe31";
const PROBE_TIMEOUT_MS = 5500;
const STORAGE_KEY = "piulink-download-mirror";

export function mirrorUrl(mirror, originUrl) {
  return mirror?.prefix ? mirror.prefix + originUrl : originUrl;
}

function readStoredMode() {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "auto" || MIRRORS.some((m) => m.id === saved)) {
      return saved;
    }
  } catch {
    // Ignore storage access errors.
  }
  return "auto";
}

function writeStoredMode(mode) {
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // Ignore storage access errors.
  }
}

function createInitialResults(status = "idle") {
  const next = {};
  for (const m of VERIFIED_MIRRORS) {
    next[m.id] = { status, ms: null };
  }
  return next;
}

const MirrorContext = createContext(null);

export function MirrorProvider({ children }) {
  const [mode, setModeState] = useState(readStoredMode);
  const [results, setResults] = useState(() => createInitialResults("idle"));
  const [probing, setProbing] = useState(false);
  const controllersRef = useRef([]);
  const runTokenRef = useRef(0);

  const abortActiveProbes = useCallback(() => {
    for (const c of controllersRef.current) {
      c.abort();
    }
    controllersRef.current = [];
  }, []);

  const setMode = useCallback((nextMode) => {
    const resolved =
      nextMode === "auto" || MIRRORS.some((m) => m.id === nextMode)
        ? nextMode
        : "auto";
    setModeState(resolved);
    writeStoredMode(resolved);
  }, []);

  const runSpeedTest = useCallback(() => {
    abortActiveProbes();
    const token = ++runTokenRef.current;
    setProbing(true);
    setResults(createInitialResults("probing"));

    const roundControllers = [];
    controllersRef.current = roundControllers;

    const tasks = VERIFIED_MIRRORS.map(async (mirror) => {
      const controller = new AbortController();
      roundControllers.push(controller);
      const timer = setTimeout(() => controller.abort(), PROBE_TIMEOUT_MS);
      const started = performance.now();
      let outcome = { status: "error", ms: null };
      try {
        const response = await fetch(mirror.prefix + PROBE_URL, {
          credentials: "omit",
          referrerPolicy: "no-referrer",
          cache: "no-store",
          signal: controller.signal,
        });
        if (!response.ok) throw new Error("probe status");
        const body = await response.text();
        if (!body.includes(PROBE_EXPECTED)) throw new Error("probe mismatch");
        outcome = {
          status: "ok",
          ms: Math.max(1, Math.round(performance.now() - started)),
        };
      } catch {
        outcome = { status: "error", ms: null };
      } finally {
        clearTimeout(timer);
      }
      if (runTokenRef.current !== token) return;
      setResults((prev) => ({
        ...prev,
        [mirror.id]: outcome,
      }));
    });

    Promise.allSettled(tasks).finally(() => {
      if (runTokenRef.current === token) {
        setProbing(false);
      }
    });
  }, [abortActiveProbes]);

  useEffect(() => {
    runSpeedTest();
    return () => {
      runTokenRef.current += 1;
      abortActiveProbes();
    };
  }, [runSpeedTest, abortActiveProbes]);

  const fastestMirror = useMemo(() => {
    let best = null;
    let bestMs = Infinity;
    for (const mirror of VERIFIED_MIRRORS) {
      const entry = results[mirror.id];
      if (entry?.status === "ok" && typeof entry.ms === "number") {
        if (entry.ms < bestMs) {
          best = mirror;
          bestMs = entry.ms;
        }
      }
    }
    return best;
  }, [results]);

  const allVerifiedFailed = useMemo(
    () =>
      !probing &&
      VERIFIED_MIRRORS.every((m) => results[m.id]?.status === "error"),
    [probing, results],
  );

  const activeMirror = useMemo(() => {
    if (mode !== "auto") {
      return MIRRORS.find((m) => m.id === mode) ?? MIRRORS[0];
    }
    if (fastestMirror) return fastestMirror;
    if (allVerifiedFailed) return DIRECT_MIRROR;
    return MIRRORS[0];
  }, [mode, fastestMirror, allVerifiedFailed]);

  const fallbackOrder = useCallback(
    (preferred) => {
      const target = preferred ?? activeMirror;
      if (target.direct) return [DIRECT_MIRROR];

      const okOthers = VERIFIED_MIRRORS.filter(
        (m) => m.id !== target.id && results[m.id]?.status === "ok",
      ).sort((a, b) => (results[a.id]?.ms ?? Infinity) - (results[b.id]?.ms ?? Infinity));

      const remaining = VERIFIED_MIRRORS.filter(
        (m) =>
          m.id !== target.id &&
          results[m.id]?.status !== "ok" &&
          results[m.id]?.status !== "error",
      );

      return [target, ...okOthers, ...remaining, DIRECT_MIRROR];
    },
    [activeMirror, results],
  );

  const value = useMemo(
    () => ({
      mirrors: MIRRORS,
      mode,
      setMode,
      results,
      probing,
      fastestMirror,
      activeMirror,
      runSpeedTest,
      fallbackOrder,
    }),
    [
      mode,
      setMode,
      results,
      probing,
      fastestMirror,
      activeMirror,
      runSpeedTest,
      fallbackOrder,
    ],
  );

  return (
    <MirrorContext.Provider value={value}>{children}</MirrorContext.Provider>
  );
}

export function useMirrors() {
  const ctx = useContext(MirrorContext);
  if (!ctx) {
    throw new Error("useMirrors must be used inside MirrorProvider");
  }
  return ctx;
}
