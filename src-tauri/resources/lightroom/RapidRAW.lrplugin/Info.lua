return {
  LrSdkVersion = 10.0,
  LrSdkMinimumVersion = 10.0,
  LrToolkitIdentifier = 'ch.cybertimon.rapidraw.sync',
  LrPluginName = 'RapidRAW Sync',
  LrPluginInfoUrl = 'https://github.com/CyberTimon/RapidRAW',
  LrForceInitPlugin = true,
  LrInitPlugin = 'Init.lua',
  LrEnablePlugin = 'Init.lua',
  LrShutdownPlugin = 'Shutdown.lua',
  LrDisablePlugin = 'Shutdown.lua',
  LrPluginInfoProvider = 'PluginInfoProvider.lua',
  LrLibraryMenuItems = {
    {
      title = 'Sync from RapidRAW',
      file = 'SyncMenuItem.lua',
    },
  },
  VERSION = { major = 1, minor = 0, revision = 1, build = 1 },
}
