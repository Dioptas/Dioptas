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
import { Button, Dialog, Input, Select } from "./ui";
import {
  isWebHost,
  registerServerFileChooser,
  resolveWebUrl,
  type WebChooserRequest,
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
  resolve: (selection: string[] | null) => void;
}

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

function joinServerPath(dir: string, filename: string): string {
  const clean = filename.trim();
  if (!clean) return dir;
  if (clean.startsWith("/") || /^[A-Za-z]:[\\/]/.test(clean)) return clean;
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? `${dir}${clean}` : `${dir}${sep}${clean}`;
}

export function ServerFileDialogHost() {
  const [active, setActive] = useState<ActivePrompt | null>(null);
  const lastDirRef = useRef<string>("");

  useEffect(() => {
    if (!isWebHost()) return;
    registerServerFileChooser(
      (request) =>
        new Promise<string[] | null>((resolve) => {
          setActive({ request, resolve });
        }),
    );
    return () => registerServerFileChooser(null);
  }, []);

  if (!active) return null;

  return (
    <ServerFileDialogModal
      key={`${active.request.title}:${active.request.kind}:${active.request.directory ?? ""}`}
      request={active.request}
      initialDirectory={active.request.directory || lastDirRef.current || ""}
      onDone={(selection, visitedDir) => {
        if (visitedDir) lastDirRef.current = visitedDir;
        const { resolve } = active;
        setActive(null);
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
  onDone: (selection: string[] | null, visitedDir?: string) => void;
}) {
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
  const [busyMessage, setBusyMessage] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const lastClickIndexRef = useRef<number | null>(null);

  const activeFilter = request.filters[filterIndex];
  const isFolderMode = request.kind === "pickFolder";
  const isSaveMode = request.kind === "saveFile";
  const isMultiMode = request.kind === "openFiles";

  const fetchDir = useCallback(
    async (targetPath: string, preserveSelection?: string[]) => {
      setLoading(true);
      setError("");
      try {
        const url = resolveWebUrl("api/fs");
        if (targetPath) url.searchParams.set("path", targetPath);
        if (isFolderMode) {
          url.searchParams.set("folders_only", "true");
        } else if (activeFilter && !activeFilter.extensions.includes("*")) {
          url.searchParams.set("extensions", activeFilter.extensions.join(","));
        }
        if (showHidden) url.searchParams.set("show_hidden", "true");

        const res = await fetch(url.toString());
        if (!res.ok) {
          const text = await res.text();
          throw new Error(text || `HTTP ${res.status}`);
        }
        const data = (await res.json()) as FsListing;
        setListing(data);
        setPathInput(data.path);
        setSelectedPaths(preserveSelection ?? []);
        lastClickIndexRef.current = null;
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setLoading(false);
      }
    },
    [activeFilter, isFolderMode, showHidden],
  );

  useEffect(() => {
    void fetchDir(pathInput || initialDirectory);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filterIndex, showHidden]);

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
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ parent: currentDir, name }),
      });
      if (!res.ok) {
        const text = await res.text();
        throw new Error(text || `HTTP ${res.status}`);
      }
      const created = (await res.json()) as { path: string };
      setCreatingFolder(false);
      setNewFolderName("");
      await fetchDir(created.path);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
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
          const res = await fetch(url.toString(), {
            method: "POST",
            body: file,
          });
          if (!res.ok) {
            const text = await res.text();
            throw new Error(text || `Upload failed (HTTP ${res.status})`);
          }
          const result = (await res.json()) as { path: string };
          uploadedPaths.push(result.path);
        }
        await fetchDir(
          currentDir,
          isMultiMode ? uploadedPaths : uploadedPaths.slice(0, 1),
        );
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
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

  const confirm = () => {
    if (isFolderMode) {
      const chosen = selectedPaths[0] || currentDir;
      if (!chosen) return;
      onDone([chosen], currentDir);
      return;
    }
    if (isSaveMode) {
      const name = saveName.trim();
      if (!name || !currentDir) return;
      onDone([joinServerPath(currentDir, name)], currentDir);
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
    if (isSaveMode || !isFolderMode) {
      onDone([entry.path], currentDir);
    }
  };

  const canConfirm = isFolderMode
    ? Boolean(currentDir)
    : isSaveMode
      ? Boolean(currentDir && saveName.trim())
      : selectedPaths.some((p) => {
          const entry = listing?.entries.find((e) => e.path === p);
          return entry ? !entry.isDir : false;
        });

  const confirmLabel = isFolderMode
    ? "Choose folder"
    : isSaveMode
      ? "Save"
      : isMultiMode && selectedPaths.length > 1
        ? `Open (${selectedPaths.length})`
        : "Open";

  const sortIndicator = (key: SortKey) =>
    sortKey === key ? (sortDir === "asc" ? "▲" : "▼") : "";

  return (
    <Dialog
      open
      className="server-file-dialog"
      aria-labelledby="server-file-dialog-title"
      onCancel={() => onDone(null, currentDir)}
    >
      <div className="server-file-dialog-header">
        <h2 id="server-file-dialog-title">{request.title}</h2>
      </div>

      <div className="server-file-toolbar">
        <Button
          type="button"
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
          title="Upload file(s) from your computer into this folder"
          disabled={!currentDir || loading || Boolean(busyMessage)}
          onClick={handleUpload}
        >
          <Upload size={15} />
        </Button>
        <Button
          type="button"
          title="Download selected file to your computer"
          disabled={!selectedSingleFile}
          onClick={handleDownload}
        >
          <Download size={15} />
        </Button>
        <Button
          type="button"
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
            <div
              role="button"
              tabIndex={0}
              className={`server-file-place${currentDir === listing.startDir ? " active" : ""}`}
              title={listing.startDir}
              onClick={() => void fetchDir(listing.startDir)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void fetchDir(listing.startDir);
              }}
            >
              <HardDrive size={14} />
              <span className="server-file-place-label">Workspace</span>
            </div>
          )}
          {listing?.homeDir && (
            <div
              role="button"
              tabIndex={0}
              className={`server-file-place${currentDir === listing.homeDir ? " active" : ""}`}
              title={listing.homeDir}
              onClick={() => listing.homeDir && void fetchDir(listing.homeDir)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && listing.homeDir) {
                  void fetchDir(listing.homeDir);
                }
              }}
            >
              <Home size={14} />
              <span className="server-file-place-label">Home</span>
            </div>
          )}

          <div className="server-file-places-heading">Favorites</div>
          {bookmarks.length === 0 ? (
            <div className="server-file-places-empty">
              Click ★ to pin folders
            </div>
          ) : (
            bookmarks.map((bm) => (
              <div
                key={bm}
                role="button"
                tabIndex={0}
                className={`server-file-place${currentDir === bm ? " active" : ""}`}
                title={bm}
                onClick={() => void fetchDir(bm)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void fetchDir(bm);
                }}
              >
                <Folder size={14} />
                <span className="server-file-place-label">
                  {folderLabel(bm)}
                </span>
                <span
                  role="button"
                  tabIndex={0}
                  className="server-file-place-remove"
                  title="Remove favorite"
                  onClick={(e) => {
                    e.stopPropagation();
                    removeBookmark(bm);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.stopPropagation();
                      removeBookmark(bm);
                    }
                  }}
                >
                  <X size={12} />
                </span>
              </div>
            ))
          )}
        </div>

        <div className="server-file-main">
          <div className="server-file-columns">
            <span />
            <span
              className="server-file-col-sort"
              onClick={() => toggleSort("name")}
            >
              Name {sortIndicator("name")}
            </span>
            <span
              className="server-file-col-sort server-file-col-right"
              onClick={() => toggleSort("modified")}
            >
              Modified {sortIndicator("modified")}
            </span>
            <span
              className="server-file-col-sort server-file-col-right"
              onClick={() => toggleSort("size")}
            >
              Size {sortIndicator("size")}
            </span>
          </div>

          <div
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
            onChange={(e) => setSaveName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && canConfirm) {
                e.preventDefault();
                confirm();
              }
            }}
          />
        </div>
      )}

      <div className="server-file-footer">
        <div className="server-file-filters">
          {!isFolderMode && request.filters.length > 0 && (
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
          <Button
            type="button"
            onClick={() => setShowHidden((prev) => !prev)}
          >
            {showHidden ? "Hide hidden" : "Show hidden"}
          </Button>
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
            disabled={!canConfirm}
            onClick={confirm}
          >
            {confirmLabel}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
