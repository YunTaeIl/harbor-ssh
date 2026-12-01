const { contextBridge, ipcRenderer, webUtils } = require('electron')
const api = {}
for (const name of ['workspaceGeometry','placeWorkspace','savePreset','removePreset','setFavorite','library','folderSave','folderRemove','moveProfile','detectImports','previewImport','applyImport','cancelImport','list', 'save', 'remove', 'forgetHostKey', 'connect', 'disconnect', 'input', 'resize', 'downloadDir', 'metrics', 'remote', 'transfer', 'dragOut', 'pick', 'clipboardRead', 'clipboardWrite', 'windowBounds', 'focusWorkspace', 'releaseWindow'])
  api[name] = (...args) => ipcRenderer.invoke(name, ...args)
api.onLibrary = callback => ipcRenderer.on('library-updated',()=>callback())
api.onEvent = callback => ipcRenderer.on('ssh-event', (_event, event) => callback(event))
api.onWindowClose = callback => ipcRenderer.on('workspace-close',(_event,key)=>callback(key))
api.filePath = file => webUtils.getPathForFile(file)
contextBridge.exposeInMainWorld('harbor', api)

