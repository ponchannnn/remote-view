// sandbox 内の preload は ES Modules を使えないため CommonJS で書く。
const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('configStore', {
  load: () => ipcRenderer.invoke('config:load'),
  save: (config) => ipcRenderer.invoke('config:save', config),
});

contextBridge.exposeInMainWorld('updates', {
  check: () => ipcRenderer.invoke('update:check'),
  install: () => ipcRenderer.invoke('update:install'),
});
