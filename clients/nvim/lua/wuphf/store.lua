-- What the plugin keeps between sessions (the mutes), as JSON in
-- stdpath("state")/wuphf.json.

local M = {}

function M.path()
  return vim.fn.stdpath("state") .. "/wuphf.json"
end

function M.load()
  local file = io.open(M.path(), "r")
  if not file then
    return {}
  end
  local content = file:read("*a")
  file:close()
  local ok, data = pcall(vim.json.decode, content)
  if not ok or type(data) ~= "table" then
    return {}
  end
  return data
end

--- Read, change with `fn(data)`, write back.
function M.update(fn)
  local data = M.load()
  fn(data)
  vim.fn.mkdir(vim.fn.fnamemodify(M.path(), ":h"), "p")
  local encoded = vim.json.encode(next(data) and data or vim.empty_dict())
  local file = assert(io.open(M.path() .. ".tmp", "w"))
  file:write(encoded)
  file:close()
  assert(vim.uv.fs_rename(M.path() .. ".tmp", M.path()))
end

return M
