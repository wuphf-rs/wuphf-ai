-- Highlight groups `Wuphf<Role>`, linked to standard groups with
-- `default = true`, so colorschemes and user overrides win.

local M = {}

M.roles = {
  Time = "Comment",
  Sender = "Identifier",
  Outgoing = "Function",
  Edited = "Comment",
  Reply = "Comment",
  Day = "Comment",
  Pending = "Comment",
  Failed = "DiagnosticError",
  Attachment = "Special",
  Unread = "DiagnosticWarn",
  Platform = "Type",
  OpenChat = "Title",
  MutedChat = "Comment",
  ChatPreview = "Comment",
  Connected = "DiagnosticOk",
  Disconnected = "DiagnosticError",
}

local names

--- Define the groups (idempotent) and return role -> group name.
function M.setup()
  if names then
    return names
  end
  names = require("nvim-ui").highlights.setup("Wuphf", M.roles)
  -- Struck-through text cannot be expressed as a link.
  vim.api.nvim_set_hl(0, "WuphfDeleted", { strikethrough = true, default = true })
  names.Deleted = "WuphfDeleted"
  return names
end

function M.get()
  return names or M.setup()
end

return M
