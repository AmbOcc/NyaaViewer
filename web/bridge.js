(() => {
  const tauri = window.__TAURI__;
  if (!tauri?.core?.invoke || !tauri?.dialog || !tauri?.event || !tauri?.window) {
    throw new Error('Nyaa Viewer requires its Tauri desktop runtime.');
  }
  const invoke = tauri.core.invoke;
  const currentWindow = tauri.window.getCurrentWindow();
  const listen = (name, callback) => tauri.event.listen(name, event => callback(event.payload));

  window.nyaaViewer = Object.freeze({
    finishStartup: async () => {
      await currentWindow.show();
      try { await tauri.window.getByLabel('splashscreen').close(); } catch {}
    },
    minimizeWindow: () => currentWindow.minimize(),
    toggleMaximize: async () => (await currentWindow.isMaximized()) ? currentWindow.unmaximize() : currentWindow.maximize(),
    closeWindow: () => currentWindow.close(),
    openVideoFile: async filePath => {
      try {
        await invoke('open_video_file', { filePath });
      } catch (error) {
        await tauri.dialog.message(String(error), { title: 'Could not open video', kind: 'error' });
      }
    },
    savePreferences: preferences => invoke('save_preferences', { preferences }),
    confirmDeleteEpisodes: paths => tauri.dialog.confirm(
      `${paths.length === 1 ? `Move “${paths[0].split(/[\\/]/).pop()}” to the Recycle Bin?` : `Move ${paths.length} episodes to the Recycle Bin?`}\n\nThe video files will be moved to the Recycle Bin, where they can be restored.`,
      { title: 'Move to Recycle Bin', kind: 'warning', okLabel: 'Move to Recycle Bin', cancelLabel: 'Cancel' }
    ),
    trashItem: filePath => invoke('trash_item', { filePath }),
    chooseAndScanDirectory: async onFolderChosen => {
      const folderPath = await tauri.dialog.open({ title: 'Choose library folder', directory: true, multiple: false });
      if (!folderPath) return null;
      onFolderChosen?.();
      return invoke('select_directory', { folderPath });
    },
    getRootDirectory: () => invoke('get_root_directory'),
    rescanLibrary: () => invoke('rescan_library'),
    clearCoverCache: () => invoke('clear_cover_cache'),
    setArtworkSearch: (title, seriesId, folderTitle, searchTerm) => invoke('set_artwork_search', { title, seriesId, folderTitle, searchTerm }),
    getPreferences: () => invoke('get_preferences'),
    getSelectedPlayerPath: () => invoke('get_player_path'),
    getPlayerLabel: () => invoke('get_player_label'),
    choosePlayer: async () => {
      const playerPath = await tauri.dialog.open({
        title: 'Select video player', multiple: false,
        filters: [{ name: 'Player executable', extensions: ['exe'] }]
      });
      return playerPath ? invoke('set_player_path', { playerPath }) : invoke('get_player_path');
    },
    clearPlayer: () => invoke('clear_player'),
    getLocalFonts: () => invoke('get_local_fonts'),
    checkInitialDirectory: () => invoke('check_initial_directory'),
    showFirstRun: () => invoke('show_first_run'),
    checkForUpdates: () => invoke('check_for_updates'),
    installUpdate: () => invoke('install_update'),
    processDroppedFolder: folderPath => invoke('process_dropped_folder', { folderPath }),
    onCoverReady: callback => listen('cover-ready', callback),
    onLibraryUpdated: callback => listen('library-updated', callback)
  });
})();
