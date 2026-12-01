/**
 * WebSocket transport and server file-chooser coordination for `dioptas-web`
 * (standalone browser or JupyterLab via `jupyter-server-proxy`).
 */

export interface DioptasWebBootstrap {
  version?: string;
  startDir?: string;
  rootDir?: string | null;
  euxfel?: boolean;
}

export interface EuxfelPulsePickerConfig {
  enabled: boolean;
  channel: string;
  offset: number;
  window: number;
}

export interface EuxfelRunState {
  proposal: number | null;
  run: number | null;
  data: string;
  label: string;
  trainId: number;
  pulseIndex: number | null;
  pulsesInTrain: number;
  shotIndex: number | null;
  totalShots: number;
  frame: number;
  frames: number;
  pulseMode: "step" | "mean" | "sum";
  pulsePicker: EuxfelPulsePickerConfig;
  pulsePickerChannels: string[];
  hasPrevRun: boolean;
  hasNextRun: boolean;
}

export interface EuxfelOpenRequest {
  proposal?: number;
  run?: number;
  data?: string;
  path?: string;
}

export type WebChooserResult =
  | string[]
  | { euxfelRun: EuxfelOpenRequest }
  | null;

export interface WebFileFilter {
  label: string;
  extensions: string[];
}

export interface WebChooserRequest {
  action: string;
  kind: "openFile" | "openFiles" | "saveFile" | "pickFolder";
  title: string;
  targetField: string;
  directReturn: boolean;
  allowEuxfel: boolean;
  directory?: string | null;
  defaultName?: string | null;
  filters: WebFileFilter[];
  stripFields: string[];
}

declare global {
  interface Window {
    __DIOPTAS_WEB__?: DioptasWebBootstrap;
  }
}

export function webBootstrap(): DioptasWebBootstrap | undefined {
  return typeof window !== "undefined" ? window.__DIOPTAS_WEB__ : undefined;
}

export function isWebHost(): boolean {
  return Boolean(webBootstrap());
}

export function isEuxfelEnabled(): boolean {
  return Boolean(webBootstrap()?.euxfel);
}

type EuxfelListener = (state: EuxfelRunState | null) => void;
const euxfelListeners = new Set<EuxfelListener>();
let currentEuxfelState: EuxfelRunState | null = null;

export function getEuxfelState(): EuxfelRunState | null {
  return currentEuxfelState;
}

export function subscribeEuxfelState(listener: EuxfelListener): () => void {
  euxfelListeners.add(listener);
  listener(currentEuxfelState);
  return () => {
    euxfelListeners.delete(listener);
  };
}

function publishEuxfelState(next: EuxfelRunState | null) {
  currentEuxfelState = next;
  for (const listener of euxfelListeners) listener(next);
}

let activeWebTransport: WebSocketTransport | null = null;
let euxfelWorkspaceRefresh: (() => Promise<void>) | null = null;

export function setActiveWebTransport(transport: WebSocketTransport | null) {
  activeWebTransport = transport;
}

export function registerEuxfelRefresh(refresh: (() => Promise<void>) | null) {
  euxfelWorkspaceRefresh = refresh;
}

export async function runEuxfelAction(
  action: "euxfel_configure" | "euxfel_step_run",
  payload: Record<string, unknown>,
): Promise<{ ok: boolean; error?: string }> {
  if (!activeWebTransport) {
    return { ok: false, error: "Web transport is not connected." };
  }
  const packet = await activeWebTransport.invoke(action, payload, [], {});
  const result = inspectHeaderResult(packet);
  if (result && result.ok === false) {
    return {
      ok: false,
      error:
        typeof result.error === "string"
          ? result.error
          : "EuXFEL command failed.",
    };
  }
  if (euxfelWorkspaceRefresh) {
    await euxfelWorkspaceRefresh();
  }
  return { ok: true };
}

/** Resolve a relative API/WS path cleanly under any JupyterHub subpath. */
export function resolveWebUrl(relativePath: string): URL {
  const base = new URL(window.location.href);
  // Ensure directory-style base when served at `/user/alice/dioptas` without trailing slash.
  if (!base.pathname.endsWith("/") && !base.pathname.endsWith(".html")) {
    base.pathname += "/";
  }
  return new URL(relativePath.replace(/^\//, ""), base);
}

function supportsDeflateRaw(): boolean {
  if (typeof DecompressionStream === "undefined") return false;
  try {
    new DecompressionStream("deflate-raw");
    return true;
  } catch {
    return false;
  }
}

export function resolveWebSocketUrl(): string {
  const url = resolveWebUrl("ws");
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  if (supportsDeflateRaw()) {
    url.searchParams.set("compress", "deflate-raw");
  }
  url.searchParams.set("bf16", "1");
  return url.toString();
}

function expandBf16Packet(packet: ArrayBuffer): ArrayBuffer {
  if (packet.byteLength < 4) return packet;
  const view = new DataView(packet);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > packet.byteLength) return packet;
  let header: {
    buffers?: { id?: string; length?: number; wireEncoding?: string }[];
    [key: string]: unknown;
  };
  try {
    header = JSON.parse(decoder.decode(new Uint8Array(packet, 4, headerLen)));
  } catch {
    return packet;
  }
  const buffers = header.buffers;
  if (!Array.isArray(buffers) || !buffers.some((b) => b.wireEncoding === "bf16")) {
    return packet;
  }

  let totalExpandedBytes = 0;
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    totalExpandedBytes += b.wireEncoding === "bf16" ? len * 2 : len;
  }

  const newBuffers = buffers.map((b) => {
    if (b.wireEncoding === "bf16") {
      const { wireEncoding: _dropped, ...rest } = b;
      return { ...rest, length: Number(b.length ?? 0) * 2 };
    }
    return b;
  });
  const newHeaderBytes = encoder.encode(
    JSON.stringify({ ...header, buffers: newBuffers }),
  );
  const out = new ArrayBuffer(4 + newHeaderBytes.byteLength + totalExpandedBytes);
  const outBytes = new Uint8Array(out);
  new DataView(out).setUint32(0, newHeaderBytes.byteLength, true);
  outBytes.set(newHeaderBytes, 4);

  let srcOffset = 4 + headerLen;
  let dstOffset = 4 + newHeaderBytes.byteLength;
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    if (b.wireEncoding === "bf16") {
      const count = len >>> 1;
      const srcView = new DataView(packet, srcOffset, len);
      const dstView = new DataView(out, dstOffset, len * 2);
      for (let i = 0; i < count; i++) {
        dstView.setUint32(i * 4, srcView.getUint16(i * 2, true) << 16, true);
      }
      srcOffset += len;
      dstOffset += len * 2;
    } else {
      outBytes.set(new Uint8Array(packet, srcOffset, len), dstOffset);
      srcOffset += len;
      dstOffset += len;
    }
  }
  return out;
}

async function decodeWireBody(
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<ArrayBuffer> {
  const decoded = deflateRaw
    ? await new Response(
        new Blob([body])
          .stream()
          .pipeThrough(new DecompressionStream("deflate-raw")),
      ).arrayBuffer()
    : body;
  return expandBf16Packet(decoded);
}

type ChooserHandler = (
  request: WebChooserRequest,
) => Promise<WebChooserResult>;

let chooserHandler: ChooserHandler | null = null;

export function registerServerFileChooser(handler: ChooserHandler | null) {
  chooserHandler = handler;
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export function encodeMetadataPacket(result: unknown): ArrayBuffer {
  const header = encoder.encode(JSON.stringify({ result, buffers: [] }));
  const packet = new Uint8Array(4 + header.byteLength);
  new DataView(packet.buffer).setUint32(0, header.byteLength, true);
  packet.set(header, 4);
  return packet.buffer;
}

function inspectHeaderResult(
  packet: ArrayBuffer,
): Record<string, unknown> | null {
  if (packet.byteLength < 4) return null;
  const view = new DataView(packet);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > packet.byteLength) return null;
  try {
    const header = JSON.parse(
      decoder.decode(new Uint8Array(packet, 4, headerLen)),
    ) as { result?: Record<string, unknown> };
    return header.result ?? null;
  } catch {
    return null;
  }
}

interface PendingCall {
  resolve: (packet: ArrayBuffer) => void;
  reject: (error: Error) => void;
}

interface ChunkAssembly {
  total: number;
  deflateRaw: boolean;
  parts: (Uint8Array | undefined)[];
  received: number;
  totalBytes: number;
}

export class WebSocketTransport {
  private socket: WebSocket | null = null;
  private connecting: Promise<WebSocket> | null = null;
  private hasConnectedOnce = false;
  private sessionLost = false;
  private nextId = 1;
  private pending = new Map<number, PendingCall>();
  private chunks = new Map<number, ChunkAssembly>();

  private deliverMessage(id: number, body: ArrayBuffer, deflateRaw: boolean) {
    if (id === 0) {
      void decodeWireBody(body, deflateRaw).then((buf) => {
        const res = inspectHeaderResult(buf);
        const msg =
          typeof res?.error === "string"
            ? res.error
            : "Dioptas server failed to start the processor.";
        const err = new Error(msg);
        for (const waiter of this.pending.values()) waiter.reject(err);
        this.pending.clear();
        this.chunks.clear();
      });
      return;
    }
    const waiter = this.pending.get(id);
    if (!waiter) return;
    this.pending.delete(id);
    void decodeWireBody(body, deflateRaw).then(waiter.resolve, (err) =>
      waiter.reject(err instanceof Error ? err : new Error(String(err))),
    );
  }

  private connect(): Promise<WebSocket> {
    if (this.sessionLost) {
      return Promise.reject(
        new Error(
          "The Dioptas server session disconnected and was reset. Reload this tab to start a fresh session.",
        ),
      );
    }
    if (this.socket && this.socket.readyState === WebSocket.OPEN) {
      return Promise.resolve(this.socket);
    }
    if (this.connecting) return this.connecting;

    this.connecting = new Promise<WebSocket>((resolve, reject) => {
      let settled = false;
      const ws = new WebSocket(resolveWebSocketUrl());
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        settled = true;
        this.hasConnectedOnce = true;
        this.socket = ws;
        this.connecting = null;
        resolve(ws);
      };
      ws.onerror = () => {
        if (!settled) {
          settled = true;
          this.connecting = null;
          reject(new Error("Cannot connect to the Dioptas web server."));
        }
      };
      ws.onclose = () => {
        if (!settled) {
          settled = true;
          this.connecting = null;
          reject(new Error("Connection to the Dioptas web server was closed."));
        }
        if (this.socket === ws) {
          this.socket = null;
        }
        if (this.hasConnectedOnce) {
          this.sessionLost = true;
          publishEuxfelState(null);
        }
        const error = new Error(
          "The Dioptas server session disconnected. Reload this tab to start a fresh session.",
        );
        for (const waiter of this.pending.values()) waiter.reject(error);
        this.pending.clear();
        this.chunks.clear();
      };
      ws.onmessage = (event) => {
        if (!(event.data instanceof ArrayBuffer) || event.data.byteLength < 9) {
          return;
        }
        const view = new DataView(event.data);
        const low = view.getUint32(0, true);
        const high = view.getUint32(4, true);
        const id = low + high * 0x1_0000_0000;
        const flags = view.getUint8(8);

        if (flags === 0 || flags === 1) {
          this.deliverMessage(id, event.data.slice(9), flags === 1);
          return;
        }

        if ((flags === 2 || flags === 3) && event.data.byteLength >= 17) {
          const chunkIndex = view.getUint32(9, true);
          const totalChunks = view.getUint32(13, true);
          if (totalChunks === 0 || chunkIndex >= totalChunks) return;
          const slice = new Uint8Array(event.data, 17);
          let entry = this.chunks.get(id);
          if (!entry || entry.total !== totalChunks) {
            entry = {
              total: totalChunks,
              deflateRaw: flags === 3,
              parts: new Array<Uint8Array | undefined>(totalChunks),
              received: 0,
              totalBytes: 0,
            };
            this.chunks.set(id, entry);
          }
          if (!entry.parts[chunkIndex]) {
            entry.parts[chunkIndex] = slice;
            entry.received += 1;
            entry.totalBytes += slice.byteLength;
          }
          if (entry.received === entry.total) {
            this.chunks.delete(id);
            const merged = new Uint8Array(entry.totalBytes);
            let offset = 0;
            for (const part of entry.parts) {
              if (!part) return;
              merged.set(part, offset);
              offset += part.byteLength;
            }
            this.deliverMessage(id, merged.buffer, entry.deflateRaw);
          }
        }
      };
    });
    return this.connecting;
  }

  private async sendOnce(
    action: string,
    payload: object,
    cachedBuffers: string[],
    cachedProducts: Record<string, string>,
  ): Promise<ArrayBuffer> {
    const ws = await this.connect();
    const id = this.nextId++;
    return new Promise<ArrayBuffer>((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      try {
        ws.send(
          JSON.stringify({
            id,
            action,
            payload,
            cachedBuffers,
            cachedProducts,
          }),
        );
      } catch (error) {
        this.pending.delete(id);
        reject(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }

  async invoke(
    action: string,
    payload: object,
    cachedBuffers: string[],
    cachedProducts: Record<string, string>,
  ): Promise<ArrayBuffer> {
    let currentAction = action;
    let currentPayload: Record<string, unknown> = {
      ...(payload as Record<string, unknown>),
    };

    for (let step = 0; step < 4; step++) {
      const packet = await this.sendOnce(
        currentAction,
        currentPayload,
        cachedBuffers,
        cachedProducts,
      );
      const result = inspectHeaderResult(packet);
      if (result && "euxfel" in result) {
        publishEuxfelState((result.euxfel as EuxfelRunState | null) ?? null);
      }
      const chooser =
        (result?.__dioptas_web_chooser as WebChooserRequest | undefined) ??
        null;
      if (!chooser) return packet;

      if (!chooserHandler) {
        return encodeMetadataPacket({
          ok: false,
          error: "Server file browser is not mounted.",
        });
      }

      const selection = await chooserHandler(chooser);
      if (!selection) {
        return encodeMetadataPacket({ ok: true, cancelled: true });
      }
      if (!Array.isArray(selection) && "euxfelRun" in selection) {
        currentAction = "euxfel_open_run";
        currentPayload = { ...selection.euxfelRun };
        continue;
      }
      if (selection.length === 0) {
        return encodeMetadataPacket({ ok: true, cancelled: true });
      }
      if (chooser.directReturn) {
        return encodeMetadataPacket({ ok: true, chosenPath: selection[0] });
      }

      currentPayload = { ...currentPayload };
      if (chooser.kind === "openFiles") {
        currentPayload[chooser.targetField] = selection;
      } else {
        currentPayload[chooser.targetField] = selection[0];
      }
      for (const field of chooser.stripFields) {
        delete currentPayload[field];
      }
    }

    return encodeMetadataPacket({
      ok: false,
      error: "Too many file-chooser steps for a single command.",
    });
  }
}
