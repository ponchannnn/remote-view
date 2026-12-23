import path from 'node:path';
import { app, BrowserWindow } from 'electron';

function createWindow() {
  const window = new BrowserWindow({
    width: 1280,
    height: 720,
    backgroundColor: '#111111',
    autoHideMenuBar: true,
  });
  window.loadFile(path.join(import.meta.dirname, 'renderer', 'index.html'));
}

app.on('window-all-closed', () => app.quit());

app.whenReady().then(createWindow);
