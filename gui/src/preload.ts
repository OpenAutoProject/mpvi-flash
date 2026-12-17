import { contextBridge, ipcRenderer, type IpcRendererEvent } from 'electron';

/** Pass replies through as values; the renderer owns the error type. */
const bridge: MpviBridge = {
  platform: process.platform,
  call: (method, params) => ipcRenderer.invoke('service:call', method, params),
  pickImage: () => ipcRenderer.invoke('dialog:pickImage') as Promise<string | null>,
  installPermissions: () =>
    ipcRenderer.invoke('permissions:install') as Promise<MpviPermissions>,
  fit: (height) => {
    ipcRenderer.send('window:fit', height);
  },
  theme: {
    get: () => ipcRenderer.invoke('theme:get') as Promise<MpviTheme>,
    set: (source) => ipcRenderer.invoke('theme:set', source) as Promise<MpviTheme>,
    onChanged: (callback) => {
      const listener = (_event: IpcRendererEvent, theme: MpviTheme) => callback(theme);
      ipcRenderer.on('theme:changed', listener);
      return () => {
        ipcRenderer.removeListener('theme:changed', listener);
      };
    },
  },
  onProgress: (callback) => {
    const listener = (_event: IpcRendererEvent, payload: MpviProgress) => callback(payload);
    ipcRenderer.on('service:progress', listener);
    return () => {
      ipcRenderer.removeListener('service:progress', listener);
    };
  },
  onExit: (callback) => {
    const listener = () => callback();
    ipcRenderer.on('service:exit', listener);
    return () => {
      ipcRenderer.removeListener('service:exit', listener);
    };
  },
};

contextBridge.exposeInMainWorld('mpvi', bridge);
