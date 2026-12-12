-- `:Wuphf [subcommand ...]`: a bare :Wuphf opens the tab.

local M = {}

local function tab()
  return require("wuphf.ui.tab")
end

local function need_tab()
  local instance = tab().instance
  if not instance or not instance:is_valid() then
    vim.notify("wuphf: open it first with :Wuphf", vim.log.levels.WARN)
    return nil
  end
  return instance
end

M.subcommands = {
  open = function(args)
    tab().open(table.concat(args, " "))
  end,
  attach = function(args)
    local instance = need_tab()
    if instance then
      if #args == 0 then
        instance:prompt_attach()
      else
        for _, path in ipairs(args) do
          instance:attach(path)
        end
      end
    end
  end,
  mute = function(args)
    local instance = need_tab()
    if not instance then
      return
    end
    if #args == 0 then
      return instance:toggle_mute()
    end
    local chat = instance.state:find_chat(table.concat(args, " "))
    if not chat then
      return vim.notify("wuphf: no chat matches " .. table.concat(args, " "), vim.log.levels.ERROR)
    end
    instance:toggle_mute(chat.key)
  end,
  reconnect = function()
    local instance = need_tab()
    if instance then
      instance:reconnect()
    end
  end,
  redraw = function()
    local instance = need_tab()
    if instance then
      instance:redraw()
    end
  end,
  build = function()
    require("wuphf.rpc").build()
  end,
}

function M.run(fargs)
  if #fargs == 0 then
    return tab().open()
  end
  local name = fargs[1]
  local subcommand = M.subcommands[name]
  if not subcommand then
    return vim.notify("wuphf: unknown subcommand " .. name, vim.log.levels.ERROR)
  end
  subcommand(vim.list_slice(fargs, 2))
end

local function chat_names(lead)
  local instance = tab().instance
  if not instance then
    return {}
  end
  local names = {}
  for _, chat in ipairs(instance.state.chats) do
    local name = chat.title or chat.chat_id
    if name:lower():find(lead:lower(), 1, true) == 1 then
      names[#names + 1] = name
    end
  end
  return names
end

function M.complete(lead, line, _)
  local words = vim.split(line:sub(1, #line - #lead), "%s+", { trimempty = true })
  if #words <= 1 then
    return vim.tbl_filter(function(name)
      return name:find(lead, 1, true) == 1
    end, vim.tbl_keys(M.subcommands))
  end
  local sub = words[2]
  if sub == "open" or sub == "mute" then
    return chat_names(lead)
  elseif sub == "attach" then
    return vim.fn.getcompletion(lead, "file")
  end
  return {}
end

return M
