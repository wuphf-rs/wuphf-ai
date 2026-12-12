-- The compose buffer (under the history): plain multi-line text. <CR> in
-- Normal mode or <C-s> in Insert mode sends it.

local ui = require("nvim-ui")
local config = require("wuphf.config")

local M = {}

function M.create(tab, relative_win)
  local keys = config.get().keys.compose
  local layout = config.get().layout
  local view = ui.Buffer.create({
    name = "wuphf://compose",
    filetype = "wuphf-compose",
    kind = "split",
    win = { split = "below", relative = relative_win, height = layout.compose_height },
    modifiable = true,
    window_options = { wrap = true, linebreak = true, cursorline = false },
    mappings = {
      n = {
        [keys.send_normal] = function()
          tab:send_compose()
        end,
        [keys.clear_reply] = function()
          tab:clear_reply()
        end,
        [keys.attach] = function()
          tab:prompt_attach()
        end,
        [keys.unattach] = function()
          tab:remove_attachment()
        end,
        [keys.close] = function()
          tab:close()
        end,
      },
      i = {
        [keys.send_insert] = function()
          tab:send_compose()
        end,
        [keys.attach] = function()
          tab:prompt_attach()
        end,
      },
    },
    on_close = function()
      tab:close()
    end,
  })
  vim.bo[view.bufnr].modifiable = true
  vim.wo[view.win].winfixheight = true
  return view
end

--- The typed text (trailing blank lines dropped).
function M.text(view)
  local lines = vim.api.nvim_buf_get_lines(view.bufnr, 0, -1, false)
  while #lines > 0 and vim.trim(lines[#lines]) == "" do
    table.remove(lines)
  end
  return table.concat(lines, "\n")
end

function M.clear(view)
  vim.api.nvim_buf_set_lines(view.bufnr, 0, -1, false, {})
end

return M
