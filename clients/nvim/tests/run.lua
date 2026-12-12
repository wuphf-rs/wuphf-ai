-- Headless test runner:
--
--   nvim --headless --clean -l clients/nvim/tests/run.lua [filter]
--
-- Runs every tests/*_spec.lua (each returns { ["name"] = function }). nvim-ui
-- comes from $NVIM_UI_PATH, else a clone of the pinned tag in .tests/.

local NVIM_UI_VERSION = "v0.2.0"

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h")
vim.opt.rtp:prepend(root)

local nvim_ui = vim.env.NVIM_UI_PATH
if not nvim_ui or nvim_ui == "" then
  nvim_ui = root .. "/.tests/nvim-ui-" .. NVIM_UI_VERSION
  if vim.fn.isdirectory(nvim_ui) == 0 then
    local result = vim.system({
      "git",
      "clone",
      "--quiet",
      "--depth=1",
      "--branch=" .. NVIM_UI_VERSION,
      "https://github.com/Propheci/nvim-ui",
      nvim_ui,
    }):wait()
    if result.code ~= 0 then
      io.stderr:write("could not clone nvim-ui: " .. (result.stderr or "") .. "\n")
      os.exit(1)
    end
  end
end
vim.opt.rtp:prepend(nvim_ui)

-- Keep the tests' state and cache out of the user's.
local scratch = vim.fn.tempname()
vim.fn.mkdir(scratch, "p")
_G.TEST_SCRATCH = scratch

_G.eq = function(expected, actual, message)
  if not vim.deep_equal(expected, actual) then
    error(
      ("%sexpected %s, got %s"):format(message and (message .. ": ") or "", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

_G.ok = function(value, message)
  if not value then
    error(message or "expected a truthy value", 2)
  end
end

local filter = arg[1]
local files = vim.fn.glob(root .. "/tests/*_spec.lua", false, true)
table.sort(files)
local failures, passed = 0, 0
for _, file in ipairs(files) do
  local spec = dofile(file)
  local names = vim.tbl_keys(spec)
  table.sort(names)
  local short = vim.fn.fnamemodify(file, ":t:r")
  for _, name in ipairs(names) do
    local full = short .. ": " .. name
    if not filter or full:find(filter, 1, true) then
      local success, err = xpcall(spec[name], debug.traceback)
      if success then
        passed = passed + 1
        io.stdout:write("ok   " .. full .. "\n")
      else
        failures = failures + 1
        io.stdout:write("FAIL " .. full .. "\n" .. tostring(err) .. "\n")
      end
    end
  end
end
io.stdout:write(("%d passed, %d failed\n"):format(passed, failures))
os.exit(failures > 0 and 1 or 0)
