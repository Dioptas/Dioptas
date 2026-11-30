import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowUp, File, Folder, Home, RefreshCw } from "lucide-react";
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

function formatBytes(size: number | null): string {
  if (size == null) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  return `${(size / (1024 * 1024 * 1024)).toFixed(2)} GB`;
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
  const [filterIndex, setFilterIndex] = useState(0);
  const [showHidden, setShowHidden] = useState(false);
  const [selectedPaths, setSelectedPaths] = useState<string[]>([]);
  const [saveName, setSaveName] = useState(request.defaultName ?? "");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const lastClickIndexRef = useRef<number | null>(null);

  const activeFilter = request.filters[filterIndex];
  const isFolderMode = request.kind === "pickFolder";
  const isSaveMode = request.kind === "saveFile";
  const isMultiMode = request.kind === "openFiles";

  const fetchDir = useCallback(
    async (targetPath: string) => {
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
        setSelectedPaths([]);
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
    if (isMultiMode && !entry.isDir && event.shiftKey && lastClickIndexRef.current !== null && listing) {
      const start = Math.min(lastClickIndexRef.current, index);
      const end = Math.max(lastClickIndexRef.current, index);
      const range = listing.entries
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
      void fetchDir(entry.path);
      return;
    }
    if (isSaveMode) {
      onDone([entry.path], currentDir);
    } else if (!isFolderMode) {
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
        {listing?.homeDir && (
          <Button
            type="button"
            title="Home directory"
            disabled={loading}
            onClick={() => listing.homeDir && void fetchDir(listing.homeDir)}
          >
            <Home size={15} />
          </Button>
        )}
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
          title="Refresh"
          disabled={loading}
          onClick={() => void fetchDir(pathInput)}
        >
          <RefreshCw size={15} />
        </Button>
      </div>

      {error && (
        <div role="alert" className="server-file-error">
          {error}
        </div>
      )}

      <div
        className="server-file-list"
        role="listbox"
        aria-multiselectable={isMultiMode}
      >
        {loading && !listing ? (
          <div className="server-file-empty">Loading server directory…</div>
        ) : listing && listing.entries.length > 0 ? (
          listing.entries.map((entry, index) => {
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
                <span className="server-file-row-size">
                  {entry.isDir ? "Folder" : formatBytes(entry.size)}
                </span>
              </div>
            );
          })
        ) : (
          <div className="server-file-empty">
            {loading ? "Loading…" : "No matching files in this folder."}
          </div>
        )}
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
