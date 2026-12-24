import { spawn } from 'node:child_process';
import path from 'node:path';
import { app, BrowserWindow, ipcMain, net, safeStorage } from 'electron';
import { createConfigStore } from './config-store.js';
import { Updater } from './updater.js';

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

function setUpUpdates() {
  const updater = new Updater({
    fetch: (url, options) => net.fetch(url, options),
    currentVersion: app.getVersion(),
    downloadDir: path.join(app.getPath('temp'), 'remote-view-update'),
    // 署名を検証するので、取得元は変えられてもよい（試験用）。
    baseUrl: process.env.REMOTE_VIEW_UPDATE_URL,
  });
  // インストールせずに動かしているときは、更新しない。
  ipcMain.handle('update:check', () => (app.isPackaged ? updater.check() : null));
  ipcMain.handle('update:install', async () => {
    const installer = await updater.download();
    // 終了を待ってから上書きし、終わったら起動し直す。
    const args = ['--updated', '/S', '--force-run'];
    const child = spawn(installer, args, { detached: true, stdio: 'ignore' });
    await new Promise((resolve, reject) => child.once('spawn', resolve).once('error', reject));
    child.unref();
    app.quit();
  });
}

app.on('window-all-closed', () => app.quit());

app.whenReady().then(() => {
  const store = createConfigStore(path.join(app.getPath('userData'), 'config.json'), {
    encrypt: (text) => safeStorage.encryptString(text).toString('base64'),
    decrypt: (data) => safeStorage.decryptString(Buffer.from(data, 'base64')),
  });
  ipcMain.handle('config:load', () => store.load());
  ipcMain.handle('config:save', (_event, config) => store.save(config));
  setUpUpdates();
  createWindow();
});
