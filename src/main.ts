import { app, BrowserWindow, dialog, ipcMain, nativeImage, net, safeStorage, shell } from "electron";
import { ChildProcessByStdio, execFileSync, spawn } from "child_process";
import fs from "fs";
import type { Writable } from "stream";

import path from "path";
import { fileURLToPath } from "url";
import type {
  OverlayUpdatePayload,
  OverlayVideoFramePayload,
} from "../webapp/src/js/overlay-types.js";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

if (process.platform === "linux" && !app.commandLine.hasSwitch("password-store")) {
  try {
    const busNames = execFileSync("dbus-send", [
      "--session",
      "--dest=org.freedesktop.DBus",
      "--type=method_call",
      "--print-reply",
      "/org/freedesktop/DBus",
      "org.freedesktop.DBus.ListNames",
    ], { encoding: "utf-8", timeout: 500 });

    if (busNames.includes("org.kde.kwalletd6")) {
      app.commandLine.appendSwitch("password-store", "kwallet6");
    } else if (busNames.includes("org.kde.kwalletd5")) {
      app.commandLine.appendSwitch("password-store", "kwallet5");
    } else if (busNames.includes("org.freedesktop.secrets")) {
      app.commandLine.appendSwitch("password-store", "gnome-libsecret");
    }
  } catch {
    // Fall back to default backend selection
  }
}

const getTrustedCertsPath = () => path.join(app.getPath("userData"), "trusted-certs.json");

function loadTrustedCerts(): Record<string, string> {
  try {
    const filePath = getTrustedCertsPath();
    if (fs.existsSync(filePath)) {
      return JSON.parse(fs.readFileSync(filePath, "utf-8")) as Record<string, string>;
    }
  } catch (err) {
    console.error("Failed to read trusted certificates:", err);
  }
  return {};
}

function saveTrustedCert(host: string, fingerprint: string): void {
  const certs = loadTrustedCerts();
  certs[host] = fingerprint;
  fs.writeFileSync(getTrustedCertsPath(), JSON.stringify(certs, null, 2));
}

export interface SavedProfile {

  profile_id: string;
  hostname: string;
  conn_uuid: string;
  username: string;
  password?: string;
  remember_password: boolean;
  autoconnect: boolean;
  server_name?: string;
  server_image?: string;
}

const getProfilesPath = () => path.join(app.getPath("userData"), "profiles.enc");

function readProfiles(): Record<string, SavedProfile> {
  const filePath = getProfilesPath();
  if (!fs.existsSync(filePath) || !safeStorage.isEncryptionAvailable()) {
    return {};
  }
  try {
    const encrypted = fs.readFileSync(filePath);
    const json = safeStorage.decryptString(encrypted);
    return JSON.parse(json) as Record<string, SavedProfile>;
  } catch (err) {
    console.error("Failed to decrypt saved profiles:", err);
    return {};
  }
}

function writeProfiles(profiles: Record<string, SavedProfile>): boolean {
  if (!safeStorage.isEncryptionAvailable()) {
    console.warn("Cannot encrypt passwords");
    return false;
  }
  const encrypted = safeStorage.encryptString(JSON.stringify(profiles));
  fs.writeFileSync(getProfilesPath(), encrypted);
  return true;
}

function registerIpcHandlers() {
  ipcMain.handle("profiles:load", () => {
    return readProfiles();
  });

  ipcMain.handle("profiles:upsert", (_event, patch: Partial<SavedProfile> & { profile_id: string }) => {
    const profiles = readProfiles();
    const existing = profiles[patch.profile_id];
    const remember = patch.remember_password ?? existing?.remember_password ?? false;

    let nextPassword: string | undefined;
    if (!remember) {
      nextPassword = undefined;
    } else if (patch.password !== undefined && patch.password.length > 0) {
      nextPassword = patch.password;
    } else {
      nextPassword = existing?.password;
    }

    const toSave: SavedProfile = {
      ...(existing ?? {
        profile_id: patch.profile_id,
        hostname: patch.hostname ?? "",
        conn_uuid: patch.conn_uuid ?? "",
        username: patch.username ?? "",
        remember_password: remember,
        autoconnect: patch.autoconnect ?? false,
      }),
      ...patch,
      remember_password: remember,
      password: nextPassword,
    };
    profiles[patch.profile_id] = toSave;
    return writeProfiles(profiles);
  });

  ipcMain.handle("profiles:delete", (_event, profileId: string) => {
    const profiles = readProfiles();
    delete profiles[profileId];
    return writeProfiles(profiles);
  });

  ipcMain.on("overlay:update", (_event, payload: OverlayUpdatePayload) => {
    console.log("overlay:update ->", payload);
    if (!overlayProc || !overlayProc.stdin.writable) {
      console.log("overlay:update -> no proc or stdin");
      return;
    }

    if (payload.theme) {
      const primaryFont = payload.theme.font_family
        ?.split(",")[0]
        ?.replace(/['"]/g, "")
        .trim() || null;

      const themeMsg = JSON.stringify({
        type: "theme",
        font_family: primaryFont,
        bg_rgba: parseCssColorToRgba(payload.theme.bg_color, [18, 20, 26, 225]),
        text_rgba: parseCssColorToRgba(payload.theme.text_color, [255, 255, 255, 255]),
        talking_rgba: parseCssColorToRgba(payload.theme.talking_color, [80, 220, 120, 255]),
        rounded: payload.theme.rounded ?? true,
      });

      if (themeMsg !== lastThemeJson) {
        lastThemeJson = themeMsg;
        overlayProc.stdin.write(themeMsg + "\n");
      }
    }

    if (payload.config) {
      const cfgMsg = JSON.stringify({
        type: "config",
        ...payload.config,
      });
      if (cfgMsg !== lastConfigJson) {
        lastConfigJson = cfgMsg;
        overlayProc.stdin.write(cfgMsg + "\n");
      }
    }

    if (payload.in_voice) {
      for (const peer of payload.peers) {
        if (peer.avatar_url) {
          void ensureOverlayAvatar(peer.avatar_url);
        }
      }
    }

    const stateMsg = JSON.stringify({
      type: "state",
      in_voice: Boolean(payload.in_voice),
      peers: payload.in_voice
        ? payload.peers.map((p) => ({
          ...p,
          avatar_key: p.avatar_url || null,
        }))
        : [],
    });
    lastOverlayStateMsg = stateMsg;

    if (mainWindow && mainWindow.isFocused()) {
      overlayProc.stdin.write(HIDDEN_OVERLAY_MSG);
    } else {
      overlayProc.stdin.write(stateMsg + "\n");
    }
  });

  ipcMain.on("overlay:frame", (_event, frame: OverlayVideoFramePayload) => {
    if (!overlayProc || !overlayProc.stdin.writable) {
      return;
    }
    if (!frame.active || !frame.rgba || !frame.width || !frame.height) {
      if (linuxShmRing) {
        const slot = linuxShmRing.releasePeer(frame.peer_id);
        overlayProc.stdin.write(
          JSON.stringify({
            type: "video_shm",
            peer_id: frame.peer_id,
            slot: slot ?? 0,
            active: false,
          }) + "\n",
        );
      } else {
        overlayProc.stdin.write(
          JSON.stringify({ type: "video_frame", peer_id: frame.peer_id, active: false }) + "\n",
        );
      }
      return;
    }
    if (mainWindow && mainWindow.isFocused()) {
      return;
    }
    const rgbaBuf = Buffer.from(frame.rgba.buffer, frame.rgba.byteOffset, frame.rgba.byteLength);

    if (linuxShmRing) {
      const slot = linuxShmRing.writeFrame(frame.peer_id, frame.width, frame.height, rgbaBuf);
      if (slot !== null) {
        overlayProc.stdin.write(
          JSON.stringify({
            type: "video_shm",
            peer_id: frame.peer_id,
            shm_path: linuxShmRing.shmPath,
            slot,
            active: true,
          }) + "\n",
        );
        return;
      }
    }

    // fallback to b64 over stdin
    overlayProc.stdin.write(
      JSON.stringify({
        type: "video_frame",
        peer_id: frame.peer_id,
        active: true,
        width: frame.width,
        height: frame.height,
        rgba_base64: rgbaBuf.toString("base64"),
      }) + "\n",
    );
  });
}

let lastConfigJson = "";

const MAX_SHM_SLOTS = 24;
const SHM_SLOT_BYTES = 65536;

class LinuxShmVideoRing {
  public readonly shmPath: string;
  private fd: number | null = null;
  private peerToSlot = new Map<string, number>();
  private freeSlots: number[] = [];
  private slotSeq = new Uint32Array(MAX_SHM_SLOTS);

  constructor() {
    this.shmPath = `/dev/shm/rebuttal-overlay-${process.pid}`;
    for (let i = MAX_SHM_SLOTS - 1; i >= 0; i--) {
      this.freeSlots.push(i);
    }
  }

  private ensureOpen(): boolean {
    if (this.fd !== null) return true;
    try {
      this.fd = fs.openSync(this.shmPath, "w+", 0o600);
      fs.ftruncateSync(this.fd, MAX_SHM_SLOTS * SHM_SLOT_BYTES);
      return true;
    } catch (err) {
      console.warn("Unable to initialize shared mem", err);
      this.fd = null;
      return false;
    }
  }

  public writeFrame(peerId: string, width: number, height: number, rgba: Buffer): number | null {
    if (rgba.byteLength + 16 > SHM_SLOT_BYTES || !this.ensureOpen() || this.fd === null) {
      return null;
    }
    let slot = this.peerToSlot.get(peerId);
    if (slot === undefined) {
      const next = this.freeSlots.pop();
      if (next === undefined) return null;
      slot = next;
      this.peerToSlot.set(peerId, slot);
    }

    const seq = (this.slotSeq[slot] + 1) >>> 0;
    this.slotSeq[slot] = seq;

    const header = Buffer.allocUnsafe(16);
    header.writeUInt32LE(seq, 0);
    header.writeUInt32LE(width, 4);
    header.writeUInt32LE(height, 8);
    header.writeUInt32LE(0, 12);

    const baseOffset = slot * SHM_SLOT_BYTES;
    fs.writeSync(this.fd, header, 0, 16, baseOffset);
    fs.writeSync(this.fd, rgba, 0, rgba.byteLength, baseOffset + 16);
    return slot;
  }

  public releasePeer(peerId: string): number | null {
    const slot = this.peerToSlot.get(peerId);
    if (slot === undefined) return null;
    this.peerToSlot.delete(peerId);
    this.freeSlots.push(slot);
    return slot;
  }

  public cleanup(): void {
    this.peerToSlot.clear();
    this.freeSlots = [];
    for (let i = MAX_SHM_SLOTS - 1; i >= 0; i--) {
      this.freeSlots.push(i);
    }
    if (this.fd !== null) {
      try {
        fs.closeSync(this.fd);
      } catch { }
      this.fd = null;
    }
    try {
      fs.unlinkSync(this.shmPath);
    } catch { }
  }
}

const linuxShmRing = process.platform === "linux" ? new LinuxShmVideoRing() : null;
const sentAvatarKeys = new Set<string>();
const pendingAvatarKeys = new Set<string>();

async function ensureOverlayAvatar(avatarUrl: string): Promise<void> {
  if (sentAvatarKeys.has(avatarUrl) || pendingAvatarKeys.has(avatarUrl)) {
    return;
  }
  pendingAvatarKeys.add(avatarUrl);
  try {
    const res = await net.fetch(avatarUrl);
    if (!res.ok) return;
    const arrBuf = await res.arrayBuffer();
    const img = nativeImage.createFromBuffer(Buffer.from(arrBuf));
    if (img.isEmpty()) return;

    const resized = img.resize({ width: 128, height: 128, quality: "better" });
    const { width: outW, height: outH } = resized.getSize();
    const bgra = resized.toBitmap();
    // twiddle RGBA <-> BGRA
    const rgba = Buffer.allocUnsafe(bgra.length);
    for (let i = 0; i < bgra.length; i += 4) {
      rgba[i] = bgra[i + 2];
      rgba[i + 1] = bgra[i + 1];
      rgba[i + 2] = bgra[i];
      rgba[i + 3] = bgra[i + 3];
    }

    sentAvatarKeys.add(avatarUrl);
    if (overlayProc && overlayProc.stdin.writable) {
      const msg = JSON.stringify({
        type: "avatar",
        avatar_key: avatarUrl,
        width: outW,
        height: outH,
        rgba_base64: rgba.toString("base64"),
      });
      overlayProc.stdin.write(msg + "\n");
      if (lastOverlayStateMsg && (!mainWindow || !mainWindow.isFocused())) {
        overlayProc.stdin.write(lastOverlayStateMsg + "\n");
      }
    }
  } catch (err) {
    console.warn("Failed to thumbnail:", avatarUrl, err);
  } finally {
    pendingAvatarKeys.delete(avatarUrl);
  }
}

const NAMED_CSS_COLORS: Record<string, [number, number, number]> = {
  lightpink: [255, 182, 193],
  lavender: [230, 230, 250],
  lightcyan: [224, 255, 255],
  black: [0, 0, 0],
  white: [255, 255, 255],
};

function parseCssColorToRgba(
  cssColor: string | undefined,
  fallback: [number, number, number, number],
): [number, number, number, number] {
  if (!cssColor) return fallback;
  const trimmed = cssColor.trim().toLowerCase();

  if (trimmed in NAMED_CSS_COLORS) {
    const [r, g, b] = NAMED_CSS_COLORS[trimmed];
    return [r, g, b, fallback[3]];
  }

  if (trimmed.startsWith("#")) {
    const hex = trimmed.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      const r = parseInt(hex[0] + hex[0], 16);
      const g = parseInt(hex[1] + hex[1], 16);
      const b = parseInt(hex[2] + hex[2], 16);
      const a = hex.length === 4 ? parseInt(hex[3] + hex[3], 16) : fallback[3];
      return [r, g, b, a];
    }
    if (hex.length === 6 || hex.length === 8) {
      const r = parseInt(hex.slice(0, 2), 16);
      const g = parseInt(hex.slice(2, 4), 16);
      const b = parseInt(hex.slice(4, 6), 16);
      const a = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) : fallback[3];
      return [r, g, b, a];
    }
  }

  const match = trimmed.match(
    /rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)/i,
  );
  if (match) {
    const r = Math.max(0, Math.min(255, Math.round(Number(match[1]))));
    const g = Math.max(0, Math.min(255, Math.round(Number(match[2]))));
    const b = Math.max(0, Math.min(255, Math.round(Number(match[3]))));
    const a =
      match[4] !== undefined
        ? Math.max(0, Math.min(255, Math.round(Number(match[4]) * 255)))
        : fallback[3];
    return [r, g, b, a];
  }
  return fallback;
}

const HIDDEN_OVERLAY_MSG = '{"type":"state","in_voice":false,"peers":[]}\n';
let lastThemeJson = "";
let lastOverlayStateMsg = "";
let mainWindow: BrowserWindow | null = null;

function createWindow() {
  const windowIconPath = app.isPackaged
    ? path.join(process.resourcesPath, "icons", "256x256.png")
    : path.join(__dirname, "..", "build", "icons", "256x256.png");

  mainWindow = new BrowserWindow({
    width: 1280,
    height: 800,
    icon: windowIconPath,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });

  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (url.startsWith("https:") || url.startsWith("http:")) {
      void shell.openExternal(url);
    }
    return { action: "deny" };
  });


  const indexPath = path.join(__dirname, "..", "webapp", "dist", "index.html");
  mainWindow.loadFile(indexPath);

  mainWindow.once("ready-to-show", () => {
    mainWindow?.show();
  });

  mainWindow.on("focus", () => {
    if (overlayProc && overlayProc.stdin.writable) {
      overlayProc.stdin.write(HIDDEN_OVERLAY_MSG);
    }
  });

  mainWindow.on("blur", () => {
    if (overlayProc && overlayProc.stdin.writable && lastOverlayStateMsg) {
      overlayProc.stdin.write(lastOverlayStateMsg + "\n");
    }
  });

  mainWindow.on("closed", () => {
    mainWindow = null;
  });
}

const pendingCertPrompts = new Map<string, Promise<boolean>>();

app.on("certificate-error", (event, webContents, url, error, certificate, callback) => {
  event.preventDefault();

  let host: string;
  try {
    host = new URL(url).host;
  } catch {
    callback(false);
    return;
  }

  const trusted = loadTrustedCerts();
  if (trusted[host] === certificate.fingerprint) {
    callback(true);
    return;
  }

  const promptKey = `${host}:${certificate.fingerprint}`;
  let promptPromise = pendingCertPrompts.get(promptKey);

  if (!promptPromise) {
    const win = BrowserWindow.fromWebContents(webContents) ?? mainWindow;
    const msgBoxOptions: Electron.MessageBoxOptions = {
      type: "warning",
      title: "Untrusted Server Certificate",
      message: `The certificate for ${host} is not trusted (${error}).`,
      detail: `Subject: ${certificate.subjectName}\nIssuer: ${certificate.issuerName}\nFingerprint: ${certificate.fingerprint}\n\nDo you want to trust this certificate for ${host}?`,
      buttons: ["Cancel", "Trust Certificate"],
      defaultId: 0,
      cancelId: 0,
    };

    promptPromise = (win
      ? dialog.showMessageBox(win, msgBoxOptions)
      : dialog.showMessageBox(msgBoxOptions)
    ).then(({ response }) => {
      const accepted = response === 1;
      if (accepted) {
        saveTrustedCert(host, certificate.fingerprint);
      }
      return accepted;
    }).finally(() => {
      pendingCertPrompts.delete(promptKey);
    });

    pendingCertPrompts.set(promptKey, promptPromise);
  }

  void promptPromise.then((accepted) => callback(accepted));
});

app.on("will-quit", () => {
  linuxShmRing?.cleanup();
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") {
    app.quit();
  }
});


let overlayProc: ChildProcessByStdio<Writable, null, null> | null = null;
function startTestOverlay() {
  if (process.platform !== "linux") {
    return;
  }

  const hasGamescope = Boolean(process.env.GAMESCOPE_WAYLAND_DISPLAY);
  const hasWayland = Boolean(process.env.WAYLAND_DISPLAY);
  const hasX11 = Boolean(process.env.DISPLAY);

  if (!hasGamescope && !hasWayland && !hasX11) {
    return;
  }

  const binPath = app.isPackaged
    ? path.join(process.resourcesPath, "bin", "rebuttal-overlay")
    : path.join(__dirname, "..", "overlay-linux", "target", "release", "rebuttal-overlay");

  if (!fs.existsSync(binPath)) {
    console.warn("Overlay binary not built yet at:", binPath);
    return;
  }

  const childEnv = { ...process.env };
  const args: string[] = [];

  if (hasGamescope) {
    args.push("--backend", "gamescope");
    childEnv.DISPLAY = ":0";
  } else if (hasWayland) {
    args.push("--backend", "wayland");
  } else {
    args.push("--backend", "x11");
  }

  overlayProc = spawn(binPath, args, {
    stdio: ["pipe", "ignore", "inherit"],
    env: childEnv,
  });
  overlayProc.on("exit", () => {
    overlayProc = null;
  });
}

app.on("before-quit", () => {
  overlayProc?.stdin.end();
});

app.commandLine.appendSwitch("ozone-platform-hint", "auto");
if (process.platform === "linux") {
  app.setDesktopName("rebuttal-client.desktop");
}

const gotSingleInstanceLock = app.requestSingleInstanceLock();
if (!gotSingleInstanceLock) {
  app.quit();
} else {
  app.on("second-instance", () => {
    if (mainWindow) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.focus();
    }
  });
}

app.whenReady().then(() => {
  if (!gotSingleInstanceLock) return;
  registerIpcHandlers();
  createWindow();
  startTestOverlay();

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      createWindow();
    }
  });
}).catch((err) => {
  console.error("Failed to start app:", err);
});