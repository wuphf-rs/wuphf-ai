-- The open chat's history (right pane). Drawn whole when a chat opens (and on
-- <C-l>, :Wuphf redraw and resizes); otherwise new messages are appended,
-- older pages prepended and changed messages re-rendered in place.

local ui = require("nvim-ui")
local config = require("wuphf.config")
local render = require("wuphf.render")

local M = {}

local function tagged(kind)
  return function(node)
    return node.options.tag and node.options.tag.kind == kind
  end
end

M.is_message = tagged("message")
M.is_pending = tagged("pending")
M.is_attachment = tagged("attachment")

function M.message_tag(id)
  return function(node)
    local tag = node.options.tag
    return tag and tag.kind == "message" and tag.id == id
  end
end

function M.pending_tag(ref)
  return function(node)
    local tag = node.options.tag
    return tag and tag.kind == "pending" and tag.ref == ref
  end
end

function M.create(tab, relative_win)
  local keys = config.get().keys.history
  local view = ui.Buffer.create({
    name = "wuphf://chat",
    filetype = "wuphf-chat",
    kind = "vsplit",
    win = { split = "right", relative = relative_win },
    window_options = {
      wrap = true,
      linebreak = true,
      breakindent = true,
      breakindentopt = "list:-1",
    },
    render = function()
      return tab:history_components()
    end,
    mappings = {
      n = {
        [keys.reply] = function(self)
          local node = self:component_at_cursor(M.is_message)
          if node then
            tab:set_reply(node.options.tag.key, node.options.tag.id)
          end
        end,
        [keys.open_attachment] = function(self)
          local node = self:component_at_cursor(M.is_attachment)
          if node then
            tab:open_attachment(node.options.tag)
          end
        end,
        [keys.save_attachment] = function(self)
          local node = self:component_at_cursor(M.is_attachment)
          if node then
            tab:save_attachment(node.options.tag)
          end
        end,
        [keys.follow] = function()
          tab:toggle_follow()
        end,
        [keys.redraw] = function()
          tab:redraw()
        end,
        [keys.older] = function()
          tab:load_older()
        end,
        [keys.compose] = function()
          tab:focus_compose(true)
        end,
        [keys.retry] = function(self)
          local node = self:component_at_cursor(M.is_pending)
          if node then
            tab:retry(node.options.tag.ref)
          end
        end,
        [keys.dismiss] = function(self)
          local node = self:component_at_cursor(M.is_pending)
          if node then
            tab:dismiss(node.options.tag.ref)
          end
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
  vim.bo[view.bufnr].formatlistpat = render.HEADER_PATTERN

  local group = vim.api.nvim_create_augroup("wuphf-history-" .. view.bufnr, { clear = true })
  vim.api.nvim_create_autocmd("CursorMoved", {
    group = group,
    buffer = view.bufnr,
    callback = function()
      if config.get().history.load_older_at_top and view:cursor_line() == 1 then
        tab:load_older()
      end
    end,
  })
  vim.api.nvim_create_autocmd({ "VimResized", "WinResized" }, {
    group = group,
    callback = function()
      if view:is_valid() and vim.api.nvim_win_is_valid(view.win) then
        local resized = vim.v.event and vim.v.event.windows
        if not resized or vim.tbl_contains(resized, view.win) then
          tab:redraw()
        end
      end
    end,
  })
  vim.api.nvim_create_autocmd("BufWipeout", {
    group = group,
    buffer = view.bufnr,
    callback = function()
      pcall(vim.api.nvim_del_augroup_by_id, group)
    end,
  })
  return view
end

return M
