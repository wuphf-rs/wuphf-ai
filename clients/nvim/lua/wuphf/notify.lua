-- Notifications for incoming messages outside the chat on screen:
-- vim.notify, and (opt-in) a desktop notification while Neovim is unfocused.
-- Muted chats notify neither way.

local config = require("wuphf.config")
local render = require("wuphf.render")
local statemod = require("wuphf.state")

local M = {}

--- Whether Neovim has focus. Without focus events from the terminal it never
--- becomes false, so desktop notifications simply never fire.
M.focused = true

local tracking = false

function M.track_focus()
  if tracking then
    return
  end
  tracking = true
  local group = vim.api.nvim_create_augroup("wuphf-focus", { clear = true })
  vim.api.nvim_create_autocmd("FocusLost", {
    group = group,
    callback = function()
      M.focused = false
    end,
  })
  vim.api.nvim_create_autocmd("FocusGained", {
    group = group,
    callback = function()
      M.focused = true
    end,
  })
end

--- Whether `message` deserves a notification at all.
function M.wanted(message, state)
  if message.direction ~= "incoming" or message.edited or message.deleted then
    return false
  end
  return not state.mutes[statemod.key_of(message)]
end

--- Title and body for `message` in `chat`.
function M.format(message, chat)
  local title = chat and (chat.title or chat.chat_id) or message.chat_id
  local sender = render.sender_of(message)
  local body = message.text and message.text ~= "" and message.text:gsub("%s+", " ")
    or (message.attachments and message.attachments[1] and ("[" .. message.attachments[1].kind .. "]"))
    or ""
  if sender ~= title then
    body = sender .. ": " .. body
  end
  return title, body
end

function M.message(message, chat, state)
  local opts = config.get().notify
  if not opts.enabled or not M.wanted(message, state) then
    return
  end
  local title, body = M.format(message, chat)
  vim.notify(title .. " — " .. body, vim.log.levels.INFO, { title = "wuphf" })
  if M.focused or not opts.desktop then
    return
  end
  if type(opts.desktop) == "function" then
    pcall(opts.desktop, message, chat)
  elseif vim.fn.executable("notify-send") == 1 then
    vim.system({ "notify-send", "--app-name=wuphf", title, body })
  end
end

return M
