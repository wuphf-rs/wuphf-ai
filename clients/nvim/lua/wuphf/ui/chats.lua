-- The chat list (left pane): one line per chat, most recently active first.
-- Small enough to redraw whole on every change; the cursor stays on its chat.

local ui = require("nvim-ui")
local config = require("wuphf.config")

local M = {}

local function is_chat(node)
  return node.options.tag and node.options.tag.kind == "chat"
end

function M.create(tab)
  local keys = config.get().keys.chats
  local view = ui.Buffer.create({
    name = "wuphf://chats",
    filetype = "wuphf-chats",
    kind = "tab",
    render = function()
      return tab:chat_components()
    end,
    mappings = {
      n = {
        [keys.open] = function(self)
          local node = self:component_at_cursor(is_chat)
          if node then
            tab:open_chat(node.options.tag.key)
          end
        end,
        [keys.mute] = function(self)
          local node = self:component_at_cursor(is_chat)
          if node then
            tab:toggle_mute(node.options.tag.key)
          end
        end,
        [keys.refresh] = function()
          tab:refresh_chats()
        end,
        [keys.close] = function()
          tab:close()
        end,
      },
    },
    on_close = function()
      tab:close()
    end,
  })
  vim.wo[view.win].winfixwidth = true
  return view
end

--- Redraw, keeping the cursor on the chat it was on.
function M.render(view)
  if not view:is_valid() then
    return
  end
  local current = view:component_at_cursor(is_chat)
  local key = current and current.options.tag.key
  view:render()
  if key then
    view:focus_component(function(node)
      return is_chat(node) and node.options.tag.key == key
    end)
  end
end

M.is_chat = is_chat

return M
