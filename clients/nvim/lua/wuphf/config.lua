-- Options: the defaults, merged once with the user's table by `setup()`. Every
-- module reads `config.get()`; none keeps its own copy.

local M = {}

M.defaults = {
  -- The core's observer endpoint (usually an SSH tunnel's local end).
  server = "http://127.0.0.1:50051",
  -- The observer token: { env = "WUPHF_OBSERVER_TOKEN" } or
  -- { cmd = { "pass", "wuphf/observer" } }. Passed to the sidecar through its
  -- environment, never on its command line.
  token = nil,
  -- The sidecar command (a string or a list). Default: `wuphf-nvim` on PATH,
  -- else this repository's `target/release/wuphf-nvim` (see `:Wuphf build`).
  cmd = nil,
  -- Messages per history page.
  page_size = 50,
  layout = {
    chats_width = 34,
    compose_height = 4,
  },
  history = {
    -- Start new chats with follow on (the cursor moves to each new message).
    follow = true,
    time_format = "%H:%M",
    -- Load an older page when the cursor reaches the first line.
    load_older_at_top = true,
  },
  notify = {
    -- vim.notify for messages in chats other than the open one.
    enabled = true,
    -- Desktop notifications while Neovim is unfocused: false, true
    -- (`notify-send`), or a function(message, chat).
    desktop = false,
  },
  -- Single-letter platform marks in the chat list.
  icons = {
    whatsapp = "W",
    telegram = "T",
    instagram = "I",
    x = "X",
    discord = "D",
    signal = "S",
    slack = "K",
    matrix = "M",
    unknown = "?",
  },
  keys = {
    chats = {
      open = "<CR>",
      mute = "m",
      refresh = "r",
      close = "q",
    },
    history = {
      reply = "r",
      open_attachment = "o",
      save_attachment = "s",
      follow = "f",
      redraw = "<C-l>",
      older = "K",
      compose = "i",
      retry = "R",
      dismiss = "x",
      close = "q",
    },
    compose = {
      send_normal = "<CR>",
      send_insert = "<C-s>",
      clear_reply = "<Esc>",
      attach = "<M-a>",
      unattach = "<M-x>",
      close = "q",
    },
  },
}

local current = vim.deepcopy(M.defaults)

--- Merge `opts` over the defaults (lists are replaced, tables merged).
function M.setup(opts)
  current = vim.tbl_deep_extend("force", vim.deepcopy(M.defaults), opts or {})
  return current
end

function M.get()
  return current
end

--- The observer token, resolved now: from its environment variable or the
--- output of its command. Returns token, err.
function M.resolve_token(token)
  token = token or current.token
  if token == nil then
    return nil
  end
  if type(token) ~= "table" then
    return nil, "token must be { env = ... } or { cmd = ... }"
  end
  if token.env then
    local value = vim.env[token.env]
    if value == nil or value == "" then
      return nil, ("environment variable %s is not set"):format(token.env)
    end
    return value
  end
  if token.cmd then
    local ok, result = pcall(function()
      return vim.system(token.cmd, { text = true }):wait()
    end)
    if not ok then
      return nil, ("token command failed: %s"):format(result)
    end
    if result.code ~= 0 then
      return nil, ("token command exited %d: %s"):format(result.code, vim.trim(result.stderr or ""))
    end
    local value = vim.trim(vim.split(result.stdout or "", "\n")[1] or "")
    if value == "" then
      return nil, "token command printed nothing"
    end
    return value
  end
  return nil, "token must be { env = ... } or { cmd = ... }"
end

return M
