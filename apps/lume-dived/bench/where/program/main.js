// An app made of Electron, with a file of its own, as the ones that come in /opt: the Dive knows it by where that file is.
const {app, BrowserWindow} = require('electron');
const [port, profile, url] = process.argv.slice(-3);
app.setPath('userData', profile);
app.commandLine.appendSwitch('ignore-certificate-errors');
app.commandLine.appendSwitch('no-proxy-server');
app.commandLine.appendSwitch('host-resolver-rules', `MAP * 127.0.0.1:${port}`);
app.whenReady().then(() => {
  app.setAccessibilitySupportEnabled(true);
  new BrowserWindow({width: 900, height: 640, autoHideMenuBar: true}).loadURL(url);
});
app.on('window-all-closed', () => app.quit());
