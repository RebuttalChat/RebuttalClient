import { contextBridge, ipcRenderer, IpcRendererEvent } from 'electron';

export type ContextBridgeApi = {
    send: (channel: string, data: unknown) => void;
    recv: (channel: string, func: (...args: unknown[]) => void) => void;
    invoke: <T = unknown>(channel: string, ...args: unknown[]) => Promise<T>;
};

const exposedApi: ContextBridgeApi = {
    send: (channel: string, data: unknown) => {
        const validChannels = ["toMain", "overlay:update", "overlay:frame"];
        if (validChannels.includes(channel)) {
            ipcRenderer.send(channel, data);
        }
    },


    recv: (channel, func) => {
        ipcRenderer.on(channel, (_event: IpcRendererEvent, ...args: unknown[]) => func(...args));
    },
    invoke: (channel, ...args) => {
        return ipcRenderer.invoke(channel, ...args);
    }
};

contextBridge.exposeInMainWorld("ipc", exposedApi);
