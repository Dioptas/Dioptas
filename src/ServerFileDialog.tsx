import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUp,
  Download,
  File,
  Folder,
  FolderPlus,
  HardDrive,
  Home,
  RefreshCw,
  Star,
  Upload,
  X,
} from "lucide-react";
import { Button, Dialog, Input, Portal, Select } from "./ui";
import {
  formatWebFetchError,
  getEuxfelState,
  isEuxfelEnabled,
  isWebHost,
  readWebFetchError,
  registerServerFileChooser,
  resolveWebUrl,
  type EuxfelSourceInfo,
  type WebChooserRequest,
  type WebChooserResult,
} from "./webTransport";
import "./serverFileDialog.css";

interface FsEntry {
  name: string;
  path: string;
  isDir: boolean;
  size: number | null;
  modifiedMs: number | null;
}

interface FsListing {
  path: string;
  parent: string | null;
  root: string | null;
  startDir: string;
  homeDir: string | null;
  entries: FsEntry[];
}

interface ActivePrompt {
  request: WebChooserRequest;
  resolve: (selection: WebChooserResult) => void;
}

interface EuxfelProposalEntry {
  proposal: number;
  name: string;
  instrument: string;
  cycle: string;
  path: string;
  archived?: boolean;
}

interface EuxfelRunEntry {
  run: number;
  name: string;
  path: string;
  hasProc?: boolean;
  hasRaw?: boolean;
  archived?: boolean;
  modifiedMs?: number | null;
  hasVarex?: boolean;
  hasJungfrau?: boolean;
  jungfrauCount?: number;
  jungfrauCalibrated?: boolean;
  detectors?: string[];
}

interface EuxfelInspectResult {
  proposal: number | null;
  run: number | null;
  data: string;
  label: string;
  path: string | null;
  trainCount: number;
  creationDate: string | null;
  ppEdges?: number;
  hasShots?: boolean | null;
  firstShotFrame?: number | null;
  sources: EuxfelSourceInfo[];
  emptySources: EuxfelSourceInfo[];
}

const EUXFEL_PROPOSAL_KEY = "dioptas.web.euxfel.proposal";
const EUXFEL_DATA_TYPE_KEY = "dioptas.web.euxfel.dataType";
const EUXFEL_SOURCE_KEY = "dioptas.web.euxfel.preferredSource";
const EUXFEL_DETECTOR_KEY = "dioptas.web.euxfel.preferredDetector";
const DIALOG_TAB_KEY = "dioptas.web.dialog.tab";

type EuxfelDataType = "all" | "proc" | "raw";
type EuxfelDetectorPref = "auto" | "varex" | "jungfrau";

type SortKey = "name" | "modified" | "size";
type SortDir = "asc" | "desc";

const BOOKMARKS_KEY = "dioptas.web.bookmarks";
const naturalCollator = new Intl.Collator(undefined, {
  numeric: true,
  sensitivity: "base",
});

function loadBookmarks(): string[] {
  try {
    const raw = localStorage.getItem(BOOKMARKS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((v): v is string => typeof v === "string" && v.length > 0)
      : [];
  } catch {
    return [];
  }
}

function saveBookmarks(paths: string[]) {
  try {
    localStorage.setItem(BOOKMARKS_KEY, JSON.stringify(paths));
  } catch {
    /* ignore storage quota errors */
  }
}

function folderLabel(path: string): string {
  const trimmed = path.replace(/[/\\]+$/, "");
  if (!trimmed) return path || "/";
  const parts = trimmed.split(/[/\\]/);
  return parts[parts.length - 1] || trimmed;
}

function formatBytes(size: number | null): string {
  if (size == null) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  return `${(size / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatModified(ms: number | null): string {
  if (ms == null) return "";
  const d = new Date(ms);
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const min = String(d.getMinutes()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd} ${hh}:${min}`;
}

interface FsStat {
  path: string;
  exists: boolean;
  isDir: boolean;
  isFile: boolean;
  size: number | null;
}

function defaultSaveExtension(
  filter: { extensions: string[] } | undefined,
  defaultName: string | null | undefined,
): string | null {
  const fromFilter = filter?.extensions.find((ext) => ext && ext !== "*");
  if (fromFilter) return fromFilter.replace(/^\./, "");
  if (defaultName) {
    const dot = defaultName.lastIndexOf(".");
    if (dot > 0 && dot < defaultName.length - 1) {
      return defaultName.slice(dot + 1);
    }
  }
  return null;
}

async function statServerPath(targetPath: string): Promise<FsStat | null> {
  const url = resolveWebUrl("api/fs/stat");
  url.searchParams.set("path", targetPath);
  const res = await fetch(url.toString());
  if (!res.ok) {
    throw await readWebFetchError(res);
  }
  return (await res.json()) as FsStat;
}

function joinServerPath(dir: string, filename: string): string {
  const clean = filename.trim();
  if (!clean) return dir;
  if (clean.startsWith("/") || /^[A-Za-z]:[\\/]/.test(clean)) return clean;
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? `${dir}${clean}` : `${dir}${sep}${clean}`;
}

export function ServerFileDialogHost() {
  const [queue, setQueue] = useState<ActivePrompt[]>([]);
  const lastDirRef = useRef<string>("");

  useEffect(() => {
    if (!isWebHost()) return;
    registerServerFileChooser(
      (request) =>
        new Promise<WebChooserResult>((resolve) => {
          setQueue((prev) => [...prev, { request, resolve }]);
        }),
    );
    return () => {
      registerServerFileChooser(null);
      setQueue((prev) => {
        for (const item of prev) item.resolve(null);
        return [];
      });
    };
  }, []);

  const active = queue[0] ?? null;
  if (!active) return null;

  return (
    <ServerFileDialogModal
      key={`${active.request.action}:${active.request.title}:${active.request.kind}:${active.request.directory ?? ""}`}
      request={active.request}
      initialDirectory={active.request.directory || lastDirRef.current || ""}
      onDone={(selection, visitedDir) => {
        if (visitedDir) lastDirRef.current = visitedDir;
        const { resolve } = active;
        setQueue((prev) => prev.slice(1));
        resolve(selection);
      }}
    />
  );
}

function ServerFileDialogModal({
  request,
  initialDirectory,
  onDone,
}: {
  request: WebChooserRequest;
  initialDirectory: string;
  onDone: (selection: WebChooserResult, visitedDir?: string) => void;
}) {
  const showEuxfelTab = isEuxfelEnabled() && request.allowEuxfel;
  const activeEuxfel = showEuxfelTab ? getEuxfelState() : null;
  const [tab, setTab] = useState<"files" | "euxfel">(() => {
    if (!showEuxfelTab) return "files";
    if (request.initialTab === "euxfel" || request.initialTab === "files") {
      return request.initialTab;
    }
    if (activeEuxfel) return "euxfel";
    try {
      const saved = localStorage.getItem(DIALOG_TAB_KEY);
      if (saved === "files" || saved === "euxfel") return saved;
    } catch {
      /* ignore */
    }
    return "euxfel";
  });
  const [euxfelProposals, setEuxfelProposals] = useState<EuxfelProposalEntry[]>(
    [],
  );
  const [proposalInput, setProposalInput] = useState(() => {
    if (activeEuxfel?.proposal) return String(activeEuxfel.proposal);
    try {
      return localStorage.getItem(EUXFEL_PROPOSAL_KEY) ?? "";
    } catch {
      return "";
    }
  });
  const [euxfelDataType, setEuxfelDataType] = useState<EuxfelDataType>(() => {
    const activeData = activeEuxfel?.data;
    if (activeData === "all" || activeData === "proc" || activeData === "raw") {
      return activeData;
    }
    try {
      const saved = localStorage.getItem(EUXFEL_DATA_TYPE_KEY);
      if (saved === "all" || saved === "proc" || saved === "raw") return saved;
    } catch {
      /* ignore */
    }
    return "all";
  });
  const [euxfelRuns, setEuxfelRuns] = useState<EuxfelRunEntry[]>([]);
  const [loadedRunsMeta, setLoadedRunsMeta] = useState<{
    proposal: number;
    data: EuxfelDataType;
  } | null>(null);
  const [euxfelRunSearch, setEuxfelRunSearch] = useState("");
  const [euxfelDetectorPref, setEuxfelDetectorPref] =
    useState<EuxfelDetectorPref>(() => {
      try {
        const saved = localStorage.getItem(EUXFEL_DETECTOR_KEY);
        if (saved === "varex" || saved === "jungfrau" || saved === "auto") {
          return saved;
        }
      } catch {
        /* ignore */
      }
      return "auto";
    });
  const [selectedRun, setSelectedRun] = useState<EuxfelRunEntry | null>(null);
  const [runInspection, setRunInspection] =
    useState<EuxfelInspectResult | null>(null);
  const [inspectLoading, setInspectLoading] = useState(false);
  const [inspectError, setInspectError] = useState("");
  const [selectedSource, setSelectedSource] = useState<string>(() => {
    if (activeEuxfel?.selectedSource) return activeEuxfel.selectedSource;
    try {
      return localStorage.getItem(EUXFEL_SOURCE_KEY) ?? "";
    } catch {
      return "";
    }
  });
  const [showOtherCameras, setShowOtherCameras] = useState(false);
  const [euxfelRunPath, setEuxfelRunPath] = useState("");
  const [euxfelLoading, setEuxfelLoading] = useState(false);
  const [euxfelError, setEuxfelError] = useState("");
  const [listing, setListing] = useState<FsListing | null>(null);
  const [pathInput, setPathInput] = useState(initialDirectory);
  const [searchQuery, setSearchQuery] = useState("");
  const [sortKey, setSortKey] = useState<SortKey>("name");
  const [sortDir, setSortDir] = useState<SortDir>("asc");
  const [filterIndex, setFilterIndex] = useState(0);
  const [showHidden, setShowHidden] = useState(false);
  const [selectedPaths, setSelectedPaths] = useState<string[]>([]);
  const [saveName, setSaveName] = useState(request.defaultName ?? "");
  const [bookmarks, setBookmarks] = useState<string[]>(() => loadBookmarks());
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [newFolderName, setNewFolderName] = useState("");
  const [overwriteTarget, setOverwriteTarget] = useState<string | null>(null);
  const [checkingSave, setCheckingSave] = useState(false);
  const [busyMessage, setBusyMessage] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const lastClickIndexRef = useRef<number | null>(null);
  const fetchSeqRef = useRef(0);
  const euxfelSeqRef = useRef(0);
  const inspectSeqRef = useRef(0);
  const fetchAbortRef = useRef<AbortController | null>(null);
  const euxfelAbortRef = useRef<AbortController | null>(null);
  const inspectAbortRef = useRef<AbortController | null>(null);
  const euxfelBootstrappedRef = useRef(false);
  const selectedSourceRef = useRef(selectedSource);
  selectedSourceRef.current = selectedSource;
  const detectorPrefRef = useRef(euxfelDetectorPref);
  detectorPrefRef.current = euxfelDetectorPref;

  useEffect(() => {
    return () => {
      fetchAbortRef.current?.abort();
      euxfelAbortRef.current?.abort();
      inspectAbortRef.current?.abort();
    };
  }, []);

  const activeFilter = request.filters[filterIndex];
  const isFolderMode = request.kind === "pickFolder";
  const isSaveMode = request.kind === "saveFile";
  const isMultiMode = request.kind === "openFiles";

  const fetchDir = useCallback(
    async (
      targetPath: string,
      preserveSelection?: string[],
      fallbackOnFailure = false,
    ) => {
      const seq = ++fetchSeqRef.current;
      fetchAbortRef.current?.abort();
      const controller = new AbortController();
      fetchAbortRef.current = controller;
      setLoading(true);
      setError("");
      setOverwriteTarget(null);
      try {
        const url = resolveWebUrl("api/fs");
        if (targetPath) url.searchParams.set("path", targetPath);
        if (isFolderMode) {
          url.searchParams.set("folders_only", "true");
        } else if (activeFilter && !activeFilter.extensions.includes("*")) {
          url.searchParams.set("extensions", activeFilter.extensions.join(","));
        }
        if (showHidden) url.searchParams.set("show_hidden", "true");

        const res = await fetch(url.toString(), { signal: controller.signal });
        if (!res.ok) {
          if (
            fallbackOnFailure &&
            targetPath &&
            res.status !== 502 &&
            res.status !== 503 &&
            res.status !== 504
          ) {
            // Stale initial directory (e.g. removed folder): fall back to server startDir.
            return void fetchDir("", preserveSelection, false);
          }
          throw await readWebFetchError(res);
        }
        const data = (await res.json()) as FsListing;
        if (seq !== fetchSeqRef.current) return;
        setListing(data);
        setPathInput(data.path);
        setSelectedPaths(preserveSelection ?? []);
        lastClickIndexRef.current = null;
      } catch (err) {
        if (
          seq !== fetchSeqRef.current ||
          (err instanceof DOMException && err.name === "AbortError")
        ) {
          return;
        }
        setError(formatWebFetchError(err));
      } finally {
        if (seq === fetchSeqRef.current) setLoading(false);
      }
    },
    [activeFilter, isFolderMode, showHidden],
  );

  useEffect(() => {
    if (tab !== "files") return;
    void fetchDir(pathInput || initialDirectory, undefined, !listing);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, filterIndex, showHidden]);

  const currentDir = listing?.path ?? pathInput;
  const isBookmarked = Boolean(currentDir && bookmarks.includes(currentDir));

  const toggleBookmark = () => {
    if (!currentDir) return;
    setBookmarks((prev) => {
      const next = prev.includes(currentDir)
        ? prev.filter((p) => p !== currentDir)
        : [...prev, currentDir];
      saveBookmarks(next);
      return next;
    });
  };

  const removeBookmark = (path: string) => {
    setBookmarks((prev) => {
      const next = prev.filter((p) => p !== path);
      saveBookmarks(next);
      return next;
    });
  };

  const toggleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortDir((prev) => (prev === "asc" ? "desc" : "asc"));
    } else {
      setSortKey(key);
      setSortDir(key === "name" ? "asc" : "desc");
    }
  };

  const visibleEntries = useMemo(() => {
    if (!listing) return [];
    const q = searchQuery.trim().toLowerCase();
    const filtered = q
      ? listing.entries.filter((e) => e.name.toLowerCase().includes(q))
      : listing.entries;
    const dirFactor = sortDir === "asc" ? 1 : -1;
    return [...filtered].sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      if (sortKey === "modified") {
        const diff = (a.modifiedMs ?? 0) - (b.modifiedMs ?? 0);
        if (diff !== 0) return diff * dirFactor;
      } else if (sortKey === "size") {
        const diff = (a.size ?? -1) - (b.size ?? -1);
        if (diff !== 0) return diff * dirFactor;
      }
      return naturalCollator.compare(a.name, b.name) * dirFactor;
    });
  }, [listing, searchQuery, sortKey, sortDir]);

  const selectedSingleFile = useMemo(() => {
    if (selectedPaths.length !== 1 || !listing) return null;
    const entry = listing.entries.find((e) => e.path === selectedPaths[0]);
    return entry && !entry.isDir ? entry : null;
  }, [selectedPaths, listing]);

  const handleCreateFolder = async () => {
    const name = newFolderName.trim();
    if (!name || !currentDir) return;
    setError("");
    setBusyMessage(`Creating ${name}…`);
    try {
      const res = await fetch(resolveWebUrl("api/fs/mkdir").toString(), {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Dioptas-Request": "1",
        },
        body: JSON.stringify({ parent: currentDir, name }),
      });
      if (!res.ok) {
        throw await readWebFetchError(res);
      }
      const created = (await res.json()) as { path: string };
      setCreatingFolder(false);
      setNewFolderName("");
      await fetchDir(created.path);
    } catch (err) {
      setError(formatWebFetchError(err));
    } finally {
      setBusyMessage("");
    }
  };

  const handleUpload = () => {
    if (!currentDir) return;
    const picker = document.createElement("input");
    picker.type = "file";
    picker.multiple = true;
    picker.onchange = async () => {
      const files = Array.from(picker.files ?? []);
      if (files.length === 0) return;
      setError("");
      const uploadedPaths: string[] = [];
      try {
        for (let i = 0; i < files.length; i++) {
          const file = files[i];
          setBusyMessage(
            `Uploading ${file.name} (${i + 1}/${files.length})…`,
          );
          const url = resolveWebUrl("api/upload");
          url.searchParams.set("dir", currentDir);
          url.searchParams.set("filename", file.name);
          let res = await fetch(url.toString(), {
            method: "POST",
            headers: { "X-Dioptas-Request": "1" },
            body: file,
          });
          if (res.status === 409) {
            const replace = window.confirm(
              `${file.name} already exists in this folder. Replace it?`,
            );
            if (!replace) continue;
            url.searchParams.set("overwrite", "1");
            res = await fetch(url.toString(), {
              method: "POST",
              headers: { "X-Dioptas-Request": "1" },
              body: file,
            });
          }
          if (!res.ok) {
            throw await readWebFetchError(
              res,
              `Upload failed (HTTP ${res.status})`,
            );
          }
          const result = (await res.json()) as { path: string };
          uploadedPaths.push(result.path);
        }
        await fetchDir(
          currentDir,
          isMultiMode ? uploadedPaths : uploadedPaths.slice(0, 1),
        );
      } catch (err) {
        setError(formatWebFetchError(err));
      } finally {
        setBusyMessage("");
      }
    };
    picker.click();
  };

  const handleDownload = () => {
    if (!selectedSingleFile) return;
    const url = resolveWebUrl("api/download");
    url.searchParams.set("path", selectedSingleFile.path);
    const link = document.createElement("a");
    link.href = url.toString();
    link.download = selectedSingleFile.name;
    document.body.appendChild(link);
    link.click();
    link.remove();
  };

  const switchTab = (next: "files" | "euxfel") => {
    setTab(next);
    try {
      localStorage.setItem(DIALOG_TAB_KEY, next);
    } catch {
      /* ignore */
    }
  };

  const inspectEuxfelRun = useCallback(
    async (
      propNum: number | null,
      runEntry: EuxfelRunEntry,
      dataType: EuxfelDataType,
    ) => {
      const seq = ++inspectSeqRef.current;
      inspectAbortRef.current?.abort();
      const controller = new AbortController();
      inspectAbortRef.current = controller;
      setInspectLoading(true);
      setInspectError("");
      try {
        const url = resolveWebUrl("api/euxfel/run-sources");
        if (propNum && propNum > 0) {
          url.searchParams.set("proposal", String(propNum));
          url.searchParams.set("run", String(runEntry.run));
        } else {
          url.searchParams.set("path", runEntry.path);
        }
        url.searchParams.set("data", dataType);
        const res = await fetch(url.toString(), { signal: controller.signal });
        if (!res.ok) {
          throw await readWebFetchError(res);
        }
        const data = (await res.json()) as EuxfelInspectResult;
        if (seq !== inspectSeqRef.current) return;
        setRunInspection(data);
        if (data.hasShots !== undefined) {
          setInspectedShotsByRun((prev) => ({
            ...prev,
            [runEntry.run]: {
              hasShots: data.hasShots ?? null,
              firstShotFrame: data.firstShotFrame ?? null,
            },
          }));
        }
        const sources = data.sources ?? [];
        const xrd = sources.filter((s) => s.category === "xrd");
        if (xrd.length > 0 && (!runEntry.detectors || runEntry.detectors.length === 0)) {
          const hasVx = xrd.some((s) => s.detector === "varex");
          const jfs = xrd.filter((s) => s.detector === "jungfrau");
          const jfProc = jfs.some((s) => s.calibrated);
          const hydrated: string[] = [];
          if (hasVx) hydrated.push("Varex");
          if (jfs.length > 0) {
            hydrated.push(
              `${jfs.length > 1 ? `Jungfrau ×${jfs.length}` : "Jungfrau"}${jfProc ? " (proc)" : ""}`,
            );
          }
          if (hydrated.length > 0) {
            setEuxfelRuns((prev) =>
              prev.map((r) =>
                r.run === runEntry.run &&
                r.path === runEntry.path &&
                (!r.detectors || r.detectors.length === 0)
                  ? { ...r, detectors: hydrated }
                  : r,
              ),
            );
          }
        }
        const detPref = detectorPrefRef.current;
        const preferred = selectedSourceRef.current;
        const prefSourceObj = sources.find((s) => s.dataset === preferred);
        if (
          prefSourceObj &&
          (detPref === "auto" || prefSourceObj.detector === detPref)
        ) {
          setSelectedSource(prefSourceObj.dataset);
        } else if (detPref !== "auto") {
          const detMatch = sources.find((s) => s.detector === detPref);
          setSelectedSource(detMatch?.dataset ?? "");
        } else if (sources.length > 0) {
          setSelectedSource(sources[0].dataset);
        } else {
          setSelectedSource("");
        }
      } catch (err) {
        if (
          seq !== inspectSeqRef.current ||
          (err instanceof DOMException && err.name === "AbortError")
        ) {
          return;
        }
        setInspectError(formatWebFetchError(err));
        setRunInspection(null);
      } finally {
        if (seq === inspectSeqRef.current) setInspectLoading(false);
      }
    },
    [],
  );

  const fetchEuxfelRuns = useCallback(
    async (propText: string, dataType: EuxfelDataType) => {
      const cleaned = propText.trim().replace(/^p/i, "");
      const num = Number(cleaned);
      if (!cleaned || !Number.isInteger(num) || num <= 0) {
        setEuxfelError("Enter a valid numeric proposal number (e.g. 11658).");
        return;
      }
      try {
        localStorage.setItem(EUXFEL_PROPOSAL_KEY, String(num));
        localStorage.setItem(EUXFEL_DATA_TYPE_KEY, dataType);
      } catch {
        /* ignore */
      }
      const seq = ++euxfelSeqRef.current;
      euxfelAbortRef.current?.abort();
      inspectAbortRef.current?.abort();
      inspectSeqRef.current += 1;
      const controller = new AbortController();
      euxfelAbortRef.current = controller;
      setEuxfelLoading(true);
      setEuxfelError("");
      setRunInspection(null);
      setInspectedShotsByRun({});
      setInspectError("");
      try {
        const url = resolveWebUrl("api/euxfel/runs");
        url.searchParams.set("proposal", String(num));
        url.searchParams.set("data", dataType);
        const res = await fetch(url.toString(), { signal: controller.signal });
        if (!res.ok) {
          throw await readWebFetchError(res);
        }
        const data = (await res.json()) as { runs?: EuxfelRunEntry[] };
        if (seq !== euxfelSeqRef.current) return;
        const runs = data.runs ?? [];
        setEuxfelRuns(runs);
        setLoadedRunsMeta({ proposal: num, data: dataType });
        const activeState = getEuxfelState();
        const currentRunNum =
          activeState?.proposal === num ? activeState.run : null;
        const initialRun =
          (currentRunNum != null
            ? runs.find((r) => r.run === currentRunNum)
            : null) ??
          runs[runs.length - 1] ??
          null;
        setSelectedRun(initialRun);
        if (initialRun) {
          void inspectEuxfelRun(num, initialRun, dataType);
        }
      } catch (err) {
        if (
          seq !== euxfelSeqRef.current ||
          (err instanceof DOMException && err.name === "AbortError")
        ) {
          return;
        }
        setEuxfelError(formatWebFetchError(err));
        setEuxfelRuns([]);
        setLoadedRunsMeta(null);
        setSelectedRun(null);
      } finally {
        if (seq === euxfelSeqRef.current) setEuxfelLoading(false);
      }
    },
    [inspectEuxfelRun],
  );

  useEffect(() => {
    if (!showEuxfelTab || tab !== "euxfel" || euxfelBootstrappedRef.current) {
      return;
    }
    const controller = new AbortController();
    let cancelled = false;
    const bootstrap = async () => {
      let initialProposal = proposalInput.trim();
      try {
        const res = await fetch(
          resolveWebUrl("api/euxfel/proposals").toString(),
          { signal: controller.signal },
        );
        if (res.ok && !cancelled) {
          const data = (await res.json()) as {
            defaultProposal?: number | null;
            proposals?: EuxfelProposalEntry[];
          };
          if (Array.isArray(data.proposals)) {
            setEuxfelProposals(data.proposals);
          }
          if (!initialProposal && data.defaultProposal && euxfelSeqRef.current === 0) {
            initialProposal = String(data.defaultProposal);
            setProposalInput(initialProposal);
          }
        }
      } catch {
        // Proposal discovery is best-effort; user can always enter a proposal manually.
      }
      if (!cancelled) {
        euxfelBootstrappedRef.current = true;
        if (initialProposal && euxfelSeqRef.current === 0) {
          void fetchEuxfelRuns(initialProposal, euxfelDataType);
        }
      }
    };
    void bootstrap();
    return () => {
      cancelled = true;
      controller.abort();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showEuxfelTab, tab]);

  const selectDetectorPref = (next: EuxfelDetectorPref) => {
    setEuxfelDetectorPref(next);
    try {
      localStorage.setItem(EUXFEL_DETECTOR_KEY, next);
    } catch {
      /* ignore */
    }
    const sources = runInspection?.sources ?? [];
    if (next === "auto") {
      if (!selectedSource && sources.length > 0) {
        setSelectedSource(sources[0].dataset);
      }
      return;
    }
    const match = sources.find((s) => s.detector === next);
    setSelectedSource(match?.dataset ?? "");
  };

  const euxfelListRef = useRef<HTMLDivElement | null>(null);
  const filesListRef = useRef<HTMLDivElement | null>(null);
  const lastScrolledRunKeyRef = useRef<string>("");
  const [inspectedShotsByRun, setInspectedShotsByRun] = useState<
    Record<number, { hasShots: boolean | null; firstShotFrame: number | null }>
  >({});

  const visibleEuxfelRuns = useMemo(() => {
    const q = euxfelRunSearch.trim().toLowerCase();
    const list = euxfelRuns.filter((r) => {
      if (!q) return true;
      return (
        r.name.toLowerCase().includes(q) ||
        String(r.run).includes(q) ||
        (r.detectors ?? []).some((d) => d.toLowerCase().includes(q))
      );
    });
    return [...list].reverse();
  }, [euxfelRuns, euxfelRunSearch]);

  const hasRunModified = useMemo(
    () => visibleEuxfelRuns.some((r) => r.modifiedMs != null),
    [visibleEuxfelRuns],
  );

  useEffect(() => {
    if (tab !== "euxfel") {
      lastScrolledRunKeyRef.current = "";
      return;
    }
    if (!selectedRun || visibleEuxfelRuns.length === 0) {
      return;
    }
    const scrollKey = `${loadedRunsMeta?.proposal ?? ""}|${loadedRunsMeta?.data ?? ""}|${euxfelRuns.length}`;
    if (lastScrolledRunKeyRef.current === scrollKey) return;
    const raf = window.requestAnimationFrame(() => {
      lastScrolledRunKeyRef.current = scrollKey;
      const selectedEl =
        euxfelListRef.current?.querySelector<HTMLElement>(
          ".server-file-euxfel-row.selected",
        );
      selectedEl?.scrollIntoView({ block: "center" });
    });
    return () => window.cancelAnimationFrame(raf);
  }, [tab, selectedRun, visibleEuxfelRuns.length, loadedRunsMeta, euxfelRuns.length]);

  const inspectedXrdSources = useMemo(
    () => (runInspection?.sources ?? []).filter((s) => s.category === "xrd"),
    [runInspection],
  );
  const inspectedOtherSources = useMemo(
    () => (runInspection?.sources ?? []).filter((s) => s.category !== "xrd"),
    [runInspection],
  );
  const inspectedEmptySources = useMemo(
    () => runInspection?.emptySources ?? [],
    [runInspection],
  );

  const selectedSourceInfo = useMemo(
    () =>
      (runInspection?.sources ?? []).find(
        (s) => s.dataset === selectedSource,
      ) ?? null,
    [runInspection, selectedSource],
  );

  const commitEuxfelRun = (
    runEntry: EuxfelRunEntry,
    sourceDataset?: string,
    explicitDetectorOverride?: "varex" | "jungfrau",
  ) => {
    const boundProp = loadedRunsMeta?.proposal;
    const boundData = loadedRunsMeta?.data ?? euxfelDataType;
    const inspectedMatchesRun =
      runInspection?.run === runEntry.run &&
      (boundProp == null || runInspection?.proposal === boundProp);
    const chosenSource =
      sourceDataset ??
      (inspectedMatchesRun && selectedSource ? selectedSource : undefined);
    const chosenDetector =
      explicitDetectorOverride ??
      (sourceDataset
        ? undefined
        : euxfelDetectorPref !== "auto"
          ? euxfelDetectorPref
          : undefined);
    if (chosenSource) {
      try {
        localStorage.setItem(EUXFEL_SOURCE_KEY, chosenSource);
      } catch {
        /* ignore */
      }
    }
    const chosenSourceObj = inspectedMatchesRun
      ? (runInspection?.sources ?? []).find((s) => s.dataset === chosenSource)
      : undefined;
    const openingRawVarex = Boolean(
      chosenSourceObj
        ? chosenSourceObj.detector === "varex" && !chosenSourceObj.calibrated
        : chosenDetector === "varex",
    );
    const initialDefaults = !activeEuxfel
      ? {
          pulsePicker: { enabled: true, check: true },
          ...(openingRawVarex
            ? { autoDark: { enabled: true, frames: 5 } }
            : {}),
        }
      : {};
    onDone(
      {
        euxfelRun: {
          proposal:
            boundProp != null && Number.isInteger(boundProp) && boundProp > 0
              ? boundProp
              : undefined,
          run: runEntry.run,
          data: boundData,
          path: runEntry.path,
          source: chosenSource,
          detector: chosenDetector,
          ...initialDefaults,
        },
      },
      currentDir,
    );
  };

  const openSelectedEuxfelRun = () => {
    const directPath = euxfelRunPath.trim();
    if (directPath) {
      const initialDefaults = !activeEuxfel
        ? {
            pulsePicker: { enabled: true, check: true },
            ...(euxfelDetectorPref === "varex"
              ? { autoDark: { enabled: true, frames: 5 } }
              : {}),
          }
        : {};
      onDone(
        {
          euxfelRun: {
            path: directPath,
            data: euxfelDataType,
            detector:
              euxfelDetectorPref !== "auto" ? euxfelDetectorPref : undefined,
            ...initialDefaults,
          },
        },
        currentDir,
      );
      return;
    }
    if (!selectedRun) return;
    commitEuxfelRun(selectedRun);
  };

  const confirm = async () => {
    if (tab === "euxfel") {
      openSelectedEuxfelRun();
      return;
    }
    if (isFolderMode) {
      const chosen = selectedPaths[0] || currentDir;
      if (!chosen) return;
      onDone([chosen], currentDir);
      return;
    }
    if (isSaveMode) {
      const name = saveName.trim();
      if (!name || !currentDir || checkingSave) return;
      const target = joinServerPath(currentDir, name);
      const defaultExt = defaultSaveExtension(activeFilter, request.defaultName);
      const baseName = folderLabel(name);
      const lowerBase = baseName.toLowerCase();
      const allowedExts = (activeFilter?.extensions ?? [])
        .map((e) => e.trim().replace(/^\./, "").toLowerCase())
        .filter((e) => e && e !== "*");
      const alreadyHasAllowedExt =
        (defaultExt && lowerBase.endsWith(`.${defaultExt.toLowerCase()}`)) ||
        allowedExts.some((ext) => lowerBase.endsWith(`.${ext}`));
      const finalTarget =
        defaultExt && !alreadyHasAllowedExt ? `${target}.${defaultExt}` : target;

      if (overwriteTarget === finalTarget) {
        onDone([finalTarget], currentDir);
        return;
      }

      setCheckingSave(true);
      setError("");
      try {
        const finalStat = await statServerPath(finalTarget);
        if (finalStat?.exists) {
          if (finalStat.isDir) {
            setError("A folder with that name already exists.");
            return;
          }
          setOverwriteTarget(finalTarget);
          return;
        }
        onDone([finalTarget], currentDir);
      } catch (err) {
        setError(formatWebFetchError(err));
      } finally {
        setCheckingSave(false);
      }
      return;
    }
    const chosenFiles = selectedPaths.filter((p) => {
      const entry = listing?.entries.find((e) => e.path === p);
      return entry ? !entry.isDir : true;
    });
    if (chosenFiles.length === 0) return;
    onDone(isMultiMode ? chosenFiles : [chosenFiles[0]], currentDir);
  };

  const handleRowClick = (
    entry: FsEntry,
    index: number,
    event: React.MouseEvent,
  ) => {
    if (isSaveMode && !entry.isDir) {
      setSaveName(entry.name);
      setSelectedPaths([entry.path]);
      setOverwriteTarget(null);
      lastClickIndexRef.current = index;
      return;
    }
    if (
      isMultiMode &&
      !entry.isDir &&
      event.shiftKey &&
      lastClickIndexRef.current !== null
    ) {
      const start = Math.min(lastClickIndexRef.current, index);
      const end = Math.max(lastClickIndexRef.current, index);
      const range = visibleEntries
        .slice(start, end + 1)
        .filter((e) => !e.isDir)
        .map((e) => e.path);
      setSelectedPaths(range);
      return;
    }
    if (isMultiMode && !entry.isDir && (event.metaKey || event.ctrlKey)) {
      setSelectedPaths((prev) =>
        prev.includes(entry.path)
          ? prev.filter((p) => p !== entry.path)
          : [...prev, entry.path],
      );
      lastClickIndexRef.current = index;
      return;
    }
    setSelectedPaths([entry.path]);
    lastClickIndexRef.current = index;
  };

  const handleRowDoubleClick = (entry: FsEntry) => {
    if (entry.isDir) {
      setSearchQuery("");
      void fetchDir(entry.path);
      return;
    }
    if (isSaveMode) {
      setSaveName(entry.name);
      setSelectedPaths([entry.path]);
      setOverwriteTarget(entry.path);
      return;
    }
    if (!isFolderMode) {
      onDone([entry.path], currentDir);
    }
  };

  const canConfirm =
    tab === "euxfel"
      ? Boolean(euxfelRunPath.trim() || selectedRun)
      : isFolderMode
        ? Boolean(currentDir)
        : isSaveMode
          ? Boolean(currentDir && saveName.trim())
          : selectedPaths.some((p) => {
              const entry = listing?.entries.find((e) => e.path === p);
              return entry ? !entry.isDir : false;
            });

  useEffect(() => {
    const lists = [euxfelListRef.current, filesListRef.current].filter(
      (el): el is HTMLDivElement => el !== null,
    );
    if (lists.length === 0) return;
    const syncGutter = () => {
      for (const el of lists) {
        const sbw = Math.max(0, el.offsetWidth - el.clientWidth);
        el.parentElement?.style.setProperty("--list-sbw", `${sbw}px`);
      }
    };
    syncGutter();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(syncGutter);
    for (const el of lists) ro.observe(el);
    return () => ro.disconnect();
  }, [tab, visibleEuxfelRuns.length, visibleEntries.length]);

  const compactCtaLabel = (label: string) =>
    label
      .replace(/\s+JF\d+K\d\s*\(JNGFR\d+\)/i, "")
      .replace(/\s+\(JNGFR\d+\)/i, "");

  const confirmLabel =
    tab === "euxfel"
      ? selectedSourceInfo && !euxfelRunPath.trim()
        ? `Open ${compactCtaLabel(selectedSourceInfo.label)}`
        : "Open Run"
      : isFolderMode
        ? "Choose folder"
        : isSaveMode
          ? overwriteTarget
            ? "Replace file"
            : "Save"
          : isMultiMode && selectedPaths.length > 1
            ? `Open (${selectedPaths.length})`
            : "Open";

  const sortIndicator = (key: SortKey) =>
    sortKey === key ? (sortDir === "asc" ? "▲" : "▼") : "";

  return (
    <Portal>
      <Dialog
        open
        className="server-file-dialog"
        aria-labelledby="server-file-dialog-title"
        onCancel={() => onDone(null, currentDir)}
      >
      <div className="server-file-dialog-header">
        <h2 id="server-file-dialog-title">
          {tab === "euxfel"
            ? "Open EuXFEL Run (EXtra-data)"
            : /euxfel/i.test(request.title)
              ? "Open Image"
              : request.title}
        </h2>
        <div className="server-file-header-controls">
          {showEuxfelTab && (
            <div
              className="server-file-tabs"
              role="tablist"
              aria-label="File browser mode"
            >
              <Button
                type="button"
                role="tab"
                aria-selected={tab === "euxfel"}
                className={`server-file-tab${tab === "euxfel" ? " is-active" : ""}`}
                onClick={() => switchTab("euxfel")}
              >
                EuXFEL Run
              </Button>
              <Button
                type="button"
                role="tab"
                aria-selected={tab === "files"}
                className={`server-file-tab${tab === "files" ? " is-active" : ""}`}
                onClick={() => switchTab("files")}
              >
                Files
              </Button>
            </div>
          )}
          <Button
            type="button"
            variant="quiet"
            className="ui-dialog-close server-file-close"
            aria-label="Close"
            title="Close"
            onClick={() => onDone(null, currentDir)}
          >
            ×
          </Button>
        </div>
      </div>

      {tab === "euxfel" ? (
        <>
          <div className="server-file-toolbar server-file-euxfel-toolbar">
            <label className="server-file-proposal-field">
              <span className="server-file-field-tag">Proposal</span>
              <Input
                className="server-file-euxfel-proposal-input"
                aria-label="EuXFEL proposal number"
                placeholder="11658"
                value={proposalInput}
                onChange={(e) => {
                  const nextVal = e.target.value;
                  setProposalInput(nextVal);
                  const parsed = Number(nextVal.trim().replace(/^p/i, ""));
                  if (loadedRunsMeta && parsed !== loadedRunsMeta.proposal) {
                    setSelectedRun(null);
                    setRunInspection(null);
                    setInspectError("");
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void fetchEuxfelRuns(proposalInput, euxfelDataType);
                  }
                }}
              />
            </label>
            {euxfelProposals.length > 0 && (
              <Select
                aria-label="Detected EuXFEL proposals"
                className="server-file-euxfel-proposal-select"
                value={
                  euxfelProposals.some(
                    (p) =>
                      String(p.proposal) ===
                      proposalInput.trim().replace(/^p/i, ""),
                  )
                    ? proposalInput.trim().replace(/^p/i, "")
                    : ""
                }
                onChange={(e) => {
                  const val = e.target.value;
                  if (!val) return;
                  setProposalInput(val);
                  void fetchEuxfelRuns(val, euxfelDataType);
                }}
              >
                <option value="">Beamtimes…</option>
                {euxfelProposals.map((p) => (
                  <option key={p.proposal} value={String(p.proposal)}>
                    {p.name}
                    {p.instrument ? ` · ${p.instrument}` : ""}
                    {p.cycle ? ` (${p.cycle})` : ""}
                    {p.archived ? " · archived" : ""}
                  </option>
                ))}
              </Select>
            )}
            <Select
              aria-label="EuXFEL data type"
              className="server-file-euxfel-data-select"
              value={euxfelDataType}
              onChange={(e) => {
                const rawVal = e.target.value;
                const next: EuxfelDataType =
                  rawVal === "proc" || rawVal === "raw" ? rawVal : "all";
                setEuxfelDataType(next);
                if (proposalInput.trim()) {
                  void fetchEuxfelRuns(proposalInput, next);
                }
              }}
            >
              <option value="all">all (proc + raw)</option>
              <option value="proc">proc only</option>
              <option value="raw">raw only</option>
            </Select>
            <Button
              type="button"
              className="server-file-icon-btn"
              aria-label="Refresh proposal runs"
              title="Refresh proposal runs"
              disabled={euxfelLoading || !proposalInput.trim()}
              onClick={() => void fetchEuxfelRuns(proposalInput, euxfelDataType)}
            >
              <RefreshCw size={14} />
            </Button>
            <Button
              type="button"
              className="server-file-open-latest"
              disabled={euxfelLoading || !proposalInput.trim()}
              title="Open the newest run in this proposal"
              onClick={() => {
                const propNum = Number(
                  proposalInput.trim().replace(/^p/i, ""),
                );
                if (!Number.isInteger(propNum) || propNum <= 0) {
                  setEuxfelError("Enter a valid numeric proposal (e.g. 11658).");
                  return;
                }
                try {
                  localStorage.setItem(EUXFEL_PROPOSAL_KEY, String(propNum));
                  localStorage.setItem(EUXFEL_DATA_TYPE_KEY, euxfelDataType);
                } catch {
                  // ignore
                }
                const initialDefaults = !activeEuxfel
                  ? {
                      pulsePicker: { enabled: true, check: true },
                      ...(euxfelDetectorPref === "varex"
                        ? { autoDark: { enabled: true, frames: 5 } }
                        : {}),
                    }
                  : {};
                onDone(
                  {
                    euxfelRun: {
                      proposal: propNum,
                      data: euxfelDataType,
                      detector:
                        euxfelDetectorPref !== "auto"
                          ? euxfelDetectorPref
                          : undefined,
                      ...initialDefaults,
                    },
                  },
                  currentDir,
                );
              }}
            >
              Open Latest
            </Button>
          </div>

          <div className="server-file-search-row server-file-euxfel-filters">
            <Input
              className="server-file-search-input"
              aria-label="Filter runs"
              placeholder="Filter run # or detector…"
              value={euxfelRunSearch}
              onChange={(e) => setEuxfelRunSearch(e.target.value)}
            />
            {euxfelRunSearch && (
              <Button
                type="button"
                className="server-file-icon-btn"
                aria-label="Clear run filter"
                title="Clear run filter"
                onClick={() => setEuxfelRunSearch("")}
              >
                <X size={14} />
              </Button>
            )}
            <div
              className="server-file-euxfel-det-filters"
              role="group"
              aria-label="Preferred detector to open"
            >
              <span className="server-file-det-prefix" aria-hidden="true">
                Open:
              </span>
              {(
                [
                  ["auto", "Auto"],
                  ["varex", "Varex"],
                  ["jungfrau", "Jungfrau"],
                ] as const
              ).map(([key, label]) => (
                <Button
                  key={key}
                  type="button"
                  className="server-file-det-pill"
                  aria-pressed={euxfelDetectorPref === key}
                  title={
                    key === "auto"
                      ? "Automatically pick the primary XRD detector in each run"
                      : `Always select and open ${label} when opening a run`
                  }
                  onClick={() => selectDetectorPref(key)}
                >
                  {label}
                </Button>
              ))}
            </div>
            <span className="server-file-euxfel-count">
              {euxfelRuns.length > 0
                ? visibleEuxfelRuns.length === euxfelRuns.length
                  ? `${euxfelRuns.length} runs`
                  : `${visibleEuxfelRuns.length} / ${euxfelRuns.length}`
                : ""}
            </span>
          </div>

          {euxfelError && (
            <div role="alert" className="server-file-error">
              {euxfelError}
            </div>
          )}

          <div className="server-file-euxfel-body">
            <div className="server-file-main">
              <div
                className={`server-file-euxfel-columns${!hasRunModified ? " no-modified" : ""}`}
              >
                <span>Run</span>
                <span>Detectors</span>
                <span className="server-file-col-right">Data</span>
                {hasRunModified && (
                  <span className="server-file-col-right">Modified</span>
                )}
              </div>
              <div
                ref={euxfelListRef}
                className="server-file-list"
                role="listbox"
                aria-label="EuXFEL runs"
              >
                {visibleEuxfelRuns.length > 0 ? (
                  visibleEuxfelRuns.map((entry, idx) => {
                    const selected = selectedRun?.run === entry.run;
                    const dataTag = entry.archived
                      ? entry.hasProc
                        ? "proc · arc"
                        : "archived"
                      : entry.hasProc && entry.hasRaw
                        ? "proc + raw"
                        : entry.hasProc
                          ? "proc"
                          : entry.hasRaw
                            ? "raw"
                            : loadedRunsMeta?.data ?? euxfelDataType;
                    const selectRunEntry = (target: EuxfelRunEntry) => {
                      setSelectedRun(target);
                      setEuxfelRunPath("");
                      void inspectEuxfelRun(
                        loadedRunsMeta?.proposal ?? null,
                        target,
                        loadedRunsMeta?.data ?? euxfelDataType,
                      );
                    };
                    return (
                      <div
                        key={`${entry.run}-${entry.path}`}
                        role="option"
                        aria-selected={selected}
                        tabIndex={0}
                        className={`server-file-euxfel-row${selected ? " selected" : ""}${!hasRunModified ? " no-modified" : ""}`}
                        onClick={() => selectRunEntry(entry)}
                        onDoubleClick={() => {
                          setSelectedRun(entry);
                          setEuxfelRunPath("");
                          commitEuxfelRun(entry);
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            commitEuxfelRun(entry);
                          } else if (e.key === " ") {
                            e.preventDefault();
                            selectRunEntry(entry);
                          } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                            e.preventDefault();
                            const delta = e.key === "ArrowDown" ? 1 : -1;
                            const nextEntry = visibleEuxfelRuns[idx + delta];
                            if (nextEntry) {
                              selectRunEntry(nextEntry);
                              const sibling =
                                delta > 0
                                  ? e.currentTarget.nextElementSibling
                                  : e.currentTarget.previousElementSibling;
                              if (sibling instanceof HTMLElement) sibling.focus();
                            }
                          }
                        }}
                      >
                        <span className="server-file-euxfel-run-name">
                          {entry.name}
                        </span>
                        <span
                          className={`server-file-euxfel-run-detectors${!entry.detectors || entry.detectors.length === 0 ? " is-unscanned" : ""}`}
                          title={(entry.detectors ?? []).join(", ")}
                        >
                          <span className="server-file-euxfel-det-text">
                            {entry.detectors && entry.detectors.length > 0
                              ? entry.detectors.join(" · ")
                              : "—"}
                          </span>
                          {inspectedShotsByRun[entry.run]?.hasShots === true ? (
                            <span className="server-file-inline-ppu is-shots">
                              PPU
                            </span>
                          ) : inspectedShotsByRun[entry.run]?.hasShots ===
                            false ? (
                            <span className="server-file-inline-ppu is-dark">
                              Dark
                            </span>
                          ) : null}
                        </span>
                        <span className="server-file-row-data">
                          <span
                            className={`server-file-data-pill${entry.hasProc ? " has-proc" : ""}`}
                          >
                            {dataTag}
                          </span>
                        </span>
                        {hasRunModified && (
                          <span className="server-file-row-date">
                            {formatModified(entry.modifiedMs ?? null)}
                          </span>
                        )}
                      </div>
                    );
                  })
                ) : (
                  <div className="server-file-empty">
                    {euxfelLoading
                      ? `Scanning runs in proposal ${proposalInput.trim() || "…"}…`
                      : euxfelRuns.length > 0
                        ? "No runs match your filter."
                        : "Enter a proposal number and press Enter, or enter a run directory below."}
                  </div>
                )}
              </div>
            </div>

            <div className="server-file-euxfel-inspector" aria-label="Detectors in selected run">
              <div className="server-file-euxfel-inspector-header">
                <span className="server-file-euxfel-inspector-title">
                  {selectedRun ? `Detectors in ${selectedRun.name}` : "Detectors"}
                </span>
                {runInspection && (
                  <span className="server-file-euxfel-inspector-badges">
                    <span className="server-file-euxfel-inspector-meta">
                      {runInspection.trainCount.toLocaleString("en-US")} trains
                    </span>
                    {runInspection.hasShots === true ? (
                      <span className="server-file-ppu-badge is-shots">
                        {runInspection.firstShotFrame != null
                          ? `PPU #${runInspection.firstShotFrame}+`
                          : "PPU shots"}
                      </span>
                    ) : runInspection.hasShots === false ? (
                      <span className="server-file-ppu-badge is-dark">
                        Dark · 0 shots
                      </span>
                    ) : null}
                  </span>
                )}
              </div>
              <div className="server-file-euxfel-inspector-body">
                {inspectLoading ? (
                  <div className="server-file-empty">
                    Inspecting run with EXtra-data…
                  </div>
                ) : inspectError ? (
                  <div role="alert" className="server-file-error">
                    {inspectError}
                  </div>
                ) : !selectedRun ? (
                  <div className="server-file-empty">
                    Select a run to view its Varex &amp; Jungfrau detectors.
                  </div>
                ) : runInspection ? (
                  <>
                    {inspectedXrdSources.length > 0 && (
                      <div className="server-file-euxfel-section">
                        <div className="server-file-places-heading">
                          XRD Detectors
                        </div>
                        <div role="listbox" aria-label="XRD Detectors">
                          {inspectedXrdSources.map((src, idx) => {
                            const isSelected = selectedSource === src.dataset;
                            return (
                              <div
                                key={src.dataset}
                                role="option"
                                aria-selected={isSelected}
                                tabIndex={0}
                                className={`server-file-euxfel-source${isSelected ? " selected" : ""}`}
                                title={src.dataset}
                                onClick={() => {
                                  setSelectedSource(src.dataset);
                                  setEuxfelRunPath("");
                                }}
                                onDoubleClick={() => {
                                  setSelectedSource(src.dataset);
                                  setEuxfelRunPath("");
                                  commitEuxfelRun(selectedRun, src.dataset);
                                }}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") {
                                    e.preventDefault();
                                    commitEuxfelRun(selectedRun, src.dataset);
                                  } else if (e.key === " ") {
                                    e.preventDefault();
                                    setSelectedSource(src.dataset);
                                    setEuxfelRunPath("");
                                  } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                                    e.preventDefault();
                                    const delta = e.key === "ArrowDown" ? 1 : -1;
                                    const nextSrc = inspectedXrdSources[idx + delta];
                                    if (nextSrc) {
                                      setSelectedSource(nextSrc.dataset);
                                      setEuxfelRunPath("");
                                      const sibling =
                                        delta > 0
                                          ? e.currentTarget.nextElementSibling
                                          : e.currentTarget.previousElementSibling;
                                      if (sibling instanceof HTMLElement) sibling.focus();
                                    }
                                  }
                                }}
                              >
                                <div className="server-file-euxfel-source-top">
                                  <span className="server-file-euxfel-source-label">
                                    {src.label}
                                  </span>
                                  <span
                                    className={`server-file-euxfel-source-tag${src.calibrated ? " is-proc" : ""}`}
                                  >
                                    {src.calibrated ? "proc" : "raw"}
                                  </span>
                                </div>
                                <div className="server-file-euxfel-source-meta">
                                  {src.shape[1]} × {src.shape[0]} ·{" "}
                                  {src.frames.toLocaleString("en-US")}{" "}
                                  {src.frames === 1 ? "frame" : "frames"}
                                  {src.pulsesPerEntry && src.pulsesPerEntry > 1
                                    ? ` (${src.pulsesPerEntry}/train)`
                                    : ""}
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      </div>
                    )}

                    {inspectedEmptySources.length > 0 && (
                      <div className="server-file-euxfel-section">
                        <div className="server-file-places-heading">
                          No frames in this run
                        </div>
                        {inspectedEmptySources.map((src) => (
                          <div
                            key={src.dataset}
                            className="server-file-euxfel-source is-empty"
                            title={`${src.dataset} (0 recorded frames)`}
                          >
                            <div className="server-file-euxfel-source-top">
                              <span className="server-file-euxfel-source-label">
                                {src.label}
                              </span>
                              <span className="server-file-euxfel-source-tag">
                                0 frames
                              </span>
                            </div>
                            <div className="server-file-euxfel-source-meta">
                              {src.shape[1]} × {src.shape[0]}
                            </div>
                          </div>
                        ))}
                      </div>
                    )}

                    {inspectedXrdSources.length === 0 &&
                      inspectedOtherSources.length === 0 && (
                        <div className="server-file-empty">
                          No 2D detector frames in this run
                          {euxfelDataType === "proc"
                            ? " (try switching to all or raw)."
                            : "."}
                        </div>
                      )}

                    {inspectedOtherSources.length > 0 && (
                      <div className="server-file-euxfel-section">
                        <Button
                          type="button"
                          variant="quiet"
                          className="server-file-euxfel-other-toggle"
                          aria-expanded={showOtherCameras}
                          onClick={() => setShowOtherCameras((v) => !v)}
                        >
                          {showOtherCameras ? "▾" : "▸"} Other cameras (
                          {inspectedOtherSources.length})
                        </Button>
                        {showOtherCameras && (
                          <div role="listbox" aria-label="Other cameras">
                            {inspectedOtherSources.map((src, idx) => {
                              const isSelected = selectedSource === src.dataset;
                              return (
                                <div
                                  key={src.dataset}
                                  role="option"
                                  aria-selected={isSelected}
                                  tabIndex={0}
                                  className={`server-file-euxfel-source${isSelected ? " selected" : ""}`}
                                  title={src.dataset}
                                  onClick={() => {
                                    setSelectedSource(src.dataset);
                                    setEuxfelRunPath("");
                                  }}
                                  onDoubleClick={() => {
                                    setSelectedSource(src.dataset);
                                    setEuxfelRunPath("");
                                    commitEuxfelRun(selectedRun, src.dataset);
                                  }}
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter") {
                                      e.preventDefault();
                                      commitEuxfelRun(selectedRun, src.dataset);
                                    } else if (e.key === " ") {
                                      e.preventDefault();
                                      setSelectedSource(src.dataset);
                                      setEuxfelRunPath("");
                                    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                                      e.preventDefault();
                                      const delta = e.key === "ArrowDown" ? 1 : -1;
                                      const nextSrc = inspectedOtherSources[idx + delta];
                                      if (nextSrc) {
                                        setSelectedSource(nextSrc.dataset);
                                        setEuxfelRunPath("");
                                        const sibling =
                                          delta > 0
                                            ? e.currentTarget.nextElementSibling
                                            : e.currentTarget.previousElementSibling;
                                        if (sibling instanceof HTMLElement) sibling.focus();
                                      }
                                    }
                                  }}
                                >
                                  <div className="server-file-euxfel-source-top">
                                    <span className="server-file-euxfel-source-label">
                                      {src.label}
                                    </span>
                                    <span
                                      className={`server-file-euxfel-source-tag${src.calibrated ? " is-proc" : ""}`}
                                    >
                                      {src.calibrated ? "proc" : "raw"}
                                    </span>
                                  </div>
                                  <div className="server-file-euxfel-source-meta">
                                    {src.shape[1]} × {src.shape[0]} ·{" "}
                                    {src.frames.toLocaleString("en-US")}{" "}
                                    {src.frames === 1 ? "frame" : "frames"}
                                  </div>
                                </div>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    )}
                  </>
                ) : null}
              </div>
            </div>
          </div>

          <div className="server-file-save-row">
            <label htmlFor="euxfel-run-dir">Or run folder</label>
            <Input
              id="euxfel-run-dir"
              className="server-file-save-input"
              placeholder="/gpfs/exfel/exp/.../raw/r0051"
              value={euxfelRunPath}
              onChange={(e) => setEuxfelRunPath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && canConfirm) {
                  e.preventDefault();
                  void confirm();
                }
              }}
            />
          </div>
        </>
      ) : (
        <>

      <div className="server-file-toolbar">
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label="Parent folder"
          title="Parent folder"
          disabled={!listing?.parent || loading}
          onClick={() => listing?.parent && void fetchDir(listing.parent)}
        >
          <ArrowUp size={15} />
        </Button>
        <Input
          className="server-file-path-input"
          aria-label="Server directory path"
          value={pathInput}
          onChange={(e) => setPathInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              void fetchDir(pathInput);
            }
          }}
        />
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label={isBookmarked ? "Remove bookmark" : "Bookmark this folder"}
          title={isBookmarked ? "Remove bookmark" : "Bookmark this folder"}
          disabled={!currentDir}
          onClick={toggleBookmark}
        >
          <Star
            size={15}
            className={isBookmarked ? "server-file-star-active" : undefined}
            fill={isBookmarked ? "currentColor" : "none"}
          />
        </Button>
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label="New folder"
          title="New folder"
          disabled={!currentDir || loading}
          onClick={() => {
            setCreatingFolder((v) => !v);
            setNewFolderName("");
          }}
        >
          <FolderPlus size={15} />
        </Button>
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label="Upload files"
          title="Upload file(s) from your computer into this folder"
          disabled={!currentDir || loading || Boolean(busyMessage)}
          onClick={handleUpload}
        >
          <Upload size={15} />
        </Button>
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label="Download selected file"
          title="Download selected file to your computer"
          disabled={!selectedSingleFile}
          onClick={handleDownload}
        >
          <Download size={15} />
        </Button>
        <Button
          type="button"
          className="server-file-icon-btn"
          aria-label="Refresh"
          title="Refresh"
          disabled={loading}
          onClick={() => void fetchDir(pathInput)}
        >
          <RefreshCw size={15} />
        </Button>
      </div>

      {creatingFolder && (
        <div className="server-file-mkdir-row">
          <Input
            className="server-file-mkdir-input"
            aria-label="New folder name"
            placeholder="New folder name"
            value={newFolderName}
            autoFocus
            onChange={(e) => setNewFolderName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void handleCreateFolder();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setCreatingFolder(false);
              }
            }}
          />
          <Button
            type="button"
            variant="primary"
            disabled={!newFolderName.trim() || Boolean(busyMessage)}
            onClick={() => void handleCreateFolder()}
          >
            Create
          </Button>
          <Button
            type="button"
            onClick={() => setCreatingFolder(false)}
          >
            Cancel
          </Button>
        </div>
      )}

      <div className="server-file-search-row">
        <Input
          className="server-file-search-input"
          aria-label="Filter files in current folder"
          placeholder="Filter files in this folder…"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
        />
        {searchQuery && (
          <Button
            type="button"
            className="server-file-icon-btn"
            aria-label="Clear filter"
            title="Clear filter"
            onClick={() => setSearchQuery("")}
          >
            <X size={14} />
          </Button>
        )}
      </div>

      {error && (
        <div role="alert" className="server-file-error">
          {error}
        </div>
      )}
      {busyMessage && <div className="server-file-status">{busyMessage}</div>}

      <div className="server-file-body">
        <div className="server-file-places" aria-label="Places and bookmarks">
          <div className="server-file-places-heading">Places</div>
          {listing?.startDir && (
            <Button
              type="button"
              variant="quiet"
              className={`server-file-place${currentDir === listing.startDir ? " active" : ""}`}
              title={listing.startDir}
              onClick={() => void fetchDir(listing.startDir)}
            >
              <HardDrive size={14} />
              <span className="server-file-place-label">Workspace</span>
            </Button>
          )}
          {listing?.homeDir && (
            <Button
              type="button"
              variant="quiet"
              className={`server-file-place${currentDir === listing.homeDir ? " active" : ""}`}
              title={listing.homeDir}
              onClick={() => listing.homeDir && void fetchDir(listing.homeDir)}
            >
              <Home size={14} />
              <span className="server-file-place-label">Home</span>
            </Button>
          )}

          <div className="server-file-places-heading">Favorites</div>
          {bookmarks.length === 0 ? (
            <div className="server-file-places-empty">
              Click ★ to pin folders
            </div>
          ) : (
            bookmarks.map((bm) => (
              <div key={bm} className="server-file-place-row">
                <Button
                  type="button"
                  variant="quiet"
                  className={`server-file-place${currentDir === bm ? " active" : ""}`}
                  title={bm}
                  onClick={() => void fetchDir(bm)}
                >
                  <Folder size={14} />
                  <span className="server-file-place-label">
                    {folderLabel(bm)}
                  </span>
                </Button>
                <Button
                  type="button"
                  variant="quiet"
                  className="server-file-place-remove"
                  aria-label={`Remove ${folderLabel(bm)} from favorites`}
                  title="Remove favorite"
                  onClick={() => removeBookmark(bm)}
                >
                  <X size={12} />
                </Button>
              </div>
            ))
          )}
        </div>

        <div className="server-file-main">
          <div className="server-file-columns">
            <span />
            <Button
              type="button"
              variant="quiet"
              className="server-file-col-sort"
              onClick={() => toggleSort("name")}
            >
              Name {sortIndicator("name")}
            </Button>
            <Button
              type="button"
              variant="quiet"
              className="server-file-col-sort server-file-col-right"
              onClick={() => toggleSort("modified")}
            >
              Modified {sortIndicator("modified")}
            </Button>
            <Button
              type="button"
              variant="quiet"
              className="server-file-col-sort server-file-col-right"
              onClick={() => toggleSort("size")}
            >
              Size {sortIndicator("size")}
            </Button>
          </div>

          <div
            ref={filesListRef}
            className="server-file-list"
            role="listbox"
            aria-multiselectable={isMultiMode}
          >
            {loading && !listing ? (
              <div className="server-file-empty">Loading server directory…</div>
            ) : visibleEntries.length > 0 ? (
              visibleEntries.map((entry, index) => {
                const selected = selectedPaths.includes(entry.path);
                return (
                  <div
                    key={entry.path}
                    role="option"
                    aria-selected={selected}
                    tabIndex={0}
                    className={`server-file-row${entry.isDir ? " is-dir" : ""}${selected ? " selected" : ""}`}
                    onClick={(e) => handleRowClick(entry, index, e)}
                    onDoubleClick={() => handleRowDoubleClick(entry)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        handleRowDoubleClick(entry);
                      }
                    }}
                  >
                    <span className="server-file-row-icon">
                      {entry.isDir ? <Folder size={15} /> : <File size={15} />}
                    </span>
                    <span className="server-file-row-name" title={entry.name}>
                      {entry.name}
                    </span>
                    <span className="server-file-row-date">
                      {formatModified(entry.modifiedMs)}
                    </span>
                    <span className="server-file-row-size">
                      {entry.isDir ? "Folder" : formatBytes(entry.size)}
                    </span>
                  </div>
                );
              })
            ) : (
              <div className="server-file-empty">
                {loading
                  ? "Loading…"
                  : searchQuery
                    ? "No files match your filter."
                    : "No matching files in this folder."}
              </div>
            )}
          </div>
        </div>
      </div>

      {isSaveMode && (
        <div className="server-file-save-row">
          <label htmlFor="server-file-save-name">File name</label>
          <Input
            id="server-file-save-name"
            className="server-file-save-input"
            value={saveName}
            onChange={(e) => {
              setSaveName(e.target.value);
              setOverwriteTarget(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && canConfirm) {
                e.preventDefault();
                void confirm();
              }
            }}
          />
        </div>
      )}
      {isSaveMode && overwriteTarget && (
        <div role="alert" className="server-file-error">
          File &ldquo;{folderLabel(overwriteTarget)}&rdquo; already exists. Click
          &ldquo;Replace file&rdquo; to overwrite it.
        </div>
      )}
        </>
      )}

      <div className="server-file-footer">
        <div className="server-file-filters">
          {tab === "files" && !isFolderMode && request.filters.length > 0 && (
            <Select
              aria-label="File type filter"
              value={String(filterIndex)}
              onChange={(e) => setFilterIndex(Number(e.target.value))}
            >
              {request.filters.map((f, i) => (
                <option key={`${f.label}-${i}`} value={String(i)}>
                  {f.label}
                </option>
              ))}
            </Select>
          )}
          {tab === "files" && (
            <Button
              type="button"
              className="server-file-hidden-toggle"
              aria-pressed={showHidden}
              onClick={() => setShowHidden((prev) => !prev)}
            >
              {showHidden ? "Hide hidden" : "Show hidden"}
            </Button>
          )}
        </div>

        <div className="server-file-actions">
          <Button
            type="button"
            onClick={() => onDone(null, currentDir)}
          >
            Cancel
          </Button>
          <Button
            type="button"
            variant="primary"
            disabled={!canConfirm || checkingSave}
            onClick={() => void confirm()}
          >
            {confirmLabel}
          </Button>
        </div>
      </div>
      </Dialog>
    </Portal>
  );
}
