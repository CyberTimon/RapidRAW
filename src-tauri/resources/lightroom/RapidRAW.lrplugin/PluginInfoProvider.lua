local LrPrefs = import 'LrPrefs'
local LrView = import 'LrView'

local bind = LrView.bind

return {
  sectionsForTopOfDialog = function(f, propertyTable)
    local prefs = LrPrefs.prefsForPlugin()
    if prefs.autoSync == nil then
      prefs.autoSync = true
    end
    return {
      {
        title = 'RapidRAW',
        f:row {
          f:checkbox {
            title = 'Apply changes from RapidRAW automatically',
            value = bind { key = 'autoSync', object = prefs },
          },
        },
      },
    }
  end,
}
