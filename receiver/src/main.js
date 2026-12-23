import path from 'node:path';
import { app, BrowserWindow, ipcMain, safeStorage } from 'electron';
import { createConfigStore } from './config-store.js';

// 既定ではローカルIPが mDNS 名に置き換えられ、sender が LAN 内の直結経路を見つけられない。
app.commandLine.appendSwitch('disable-features', 'WebRtcHideLocalIpsWithMdns');

function createWindow() {
  const window = new BrowserWindow({
    width: 1280,
    height: 760,
    backgroundColor: '#111111',
    autoHideMenuBar: true,
    webPreferences: { preload: path.join(import.meta.dirname, 'preload.cjs') },
  });
  window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
  window.webContents.on('will-navigate', (event) => event.preventDefault());
  window.loadFile(path.join(import.meta.dirname, 'renderer', 'index.html'));
}

app.on('window-all-closed', () => app.quit());

app.whenReady().then(() => {
  const store = createConfigStore(path.join(app.getPath('userData'), 'config.json'), {
    encrypt: (text) => safeStorage.encryptString(text).toString('base64'),
    decrypt: (data) => safeStorage.decryptString(Buffer.from(data, 'base64')),
  });
  ipcMain.handle('config:load', () => store.load());
  ipcMain.handle('config:save', (_event, config) => store.save(config));
  createWindow();
});
