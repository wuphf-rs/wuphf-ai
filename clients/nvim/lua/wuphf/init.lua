-- wuphf.nvim: read and answer every chat wuphf bridges, from a Neovim tab.
--
--   require("wuphf").setup({ token = { env = "WUPHF_OBSERVER_TOKEN" } })
--   :Wuphf
--
-- Inert until used: setup() only merges options and defines highlights; the
-- defaults apply without it. See :help wuphf.

local M = {}

function M.setup(opts)
  require("wuphf.config").setup(opts)
  require("wuphf.highlights").setup()
end

--- Open the tab, optionally with the chat best matching `query`.
function M.open(query)
  return require("wuphf.ui.tab").open(query)
end

--- Build the sidecar from this repository (for lazy.nvim's `build`).
function M.build()
  require("wuphf.rpc").build()
end

return M
