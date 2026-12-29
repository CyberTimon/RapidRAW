local LrTasks = import 'LrTasks'

local Sync = require 'RapidRAWSync'

LrTasks.startAsyncTask(function()
  Sync.run(true)
end)
