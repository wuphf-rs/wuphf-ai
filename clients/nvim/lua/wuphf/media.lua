-- Attachments: open (download once into the cache, then the system viewer),
-- save elsewhere, and pick files to send.

local ui = require("nvim-ui")

local M = {}

--- Downloads in flight: client_ref -> { media_id, done = fn(err, path) }.
M.downloading = {}

local mime_extensions = {
  ["image/jpeg"] = ".jpg",
  ["image/png"] = ".png",
  ["image/webp"] = ".webp",
  ["image/gif"] = ".gif",
  ["video/mp4"] = ".mp4",
  ["video/webm"] = ".webm",
  ["video/quicktime"] = ".mov",
  ["audio/ogg"] = ".ogg",
  ["audio/mpeg"] = ".mp3",
  ["audio/mp4"] = ".m4a",
  ["application/pdf"] = ".pdf",
  ["application/x-tgsticker"] = ".tgs",
}

--- The extension to cache a file under: its name's, else its MIME type's.
function M.extension(tag)
  local name_ext = tag.file_name and tag.file_name:match("(%.[%w]+)$")
  if name_ext then
    return name_ext:lower()
  end
  return mime_extensions[tag.mime_type or ""] or ""
end

function M.cache_dir()
  return vim.fn.stdpath("cache") .. "/wuphf/media"
end

--- Where media `tag` is cached. Media ids are opaque; keep them path-safe.
function M.cache_path(tag)
  local id = tostring(tag.media_id):gsub("[^%w%-_.]", "_")
  return M.cache_dir() .. "/" .. id .. M.extension(tag)
end

local function cached(tag)
  local path = M.cache_path(tag)
  local stat = vim.uv.fs_stat(path)
  if not stat then
    return nil
  end
  if tag.size_bytes and stat.size ~= tag.size_bytes then
    return nil
  end
  return path
end

local function attachment_tag(media_id)
  return function(node)
    local t = node.options.tag
    return t and t.kind == "attachment" and t.media_id == media_id
  end
end

--- Download `tag` to `path`, spinning on its line. `done(err, path)`.
function M.download(tab, tag, path, done)
  local ref = "dl-" .. tag.media_id .. "-" .. vim.uv.hrtime()
  M.downloading[ref] = { media_id = tag.media_id }
  ui.Spinner.inline(tab.history, ref, {
    find = attachment_tag(tag.media_id),
    label = "downloading…",
    hl = tab.hl.Pending,
  })
  tab:call("download", {
    media_id = tag.media_id,
    path = path,
    size = tag.size_bytes,
    client_ref = ref,
  }, function(err, result)
    M.downloading[ref] = nil
    ui.Spinner.stop_inline(tab.history, ref)
    done(err, result and result.path)
  end)
end

function M.on_progress(tab, ref, amount)
  local download = M.downloading[ref]
  if download then
    ui.Spinner.inline(tab.history, ref, {
      find = attachment_tag(download.media_id),
      label = "downloading " .. amount,
      hl = tab.hl.Pending,
    })
  end
end

local function open_path(path)
  local ok, err = pcall(vim.ui.open, path)
  if not ok then
    vim.notify("wuphf: could not open " .. path .. ": " .. tostring(err), vim.log.levels.ERROR)
  end
end

function M.open(tab, tag)
  local path = cached(tag)
  if path then
    return open_path(path)
  end
  M.download(tab, tag, M.cache_path(tag), function(err, downloaded)
    if err then
      return vim.notify("wuphf: download failed: " .. err, vim.log.levels.ERROR)
    end
    open_path(downloaded)
  end)
end

function M.save(tab, tag)
  local name = tag.file_name or (tag.media_id .. M.extension(tag))
  local default = vim.fn.expand("~/Downloads/") .. name
  vim.ui.input({ prompt = "Save to: ", default = default, completion = "file" }, function(input)
    if not input or input == "" then
      return
    end
    local target = vim.fn.fnamemodify(vim.fn.expand(input), ":p")
    local from_cache = cached(tag)
    if from_cache then
      vim.fn.mkdir(vim.fn.fnamemodify(target, ":h"), "p")
      local ok, err = vim.uv.fs_copyfile(from_cache, target)
      if not ok then
        return vim.notify("wuphf: save failed: " .. tostring(err), vim.log.levels.ERROR)
      end
      return vim.notify("wuphf: saved " .. target)
    end
    M.download(tab, tag, target, function(err)
      if err then
        return vim.notify("wuphf: save failed: " .. err, vim.log.levels.ERROR)
      end
      vim.notify("wuphf: saved " .. target)
    end)
  end)
end

function M.prompt_attach(tab)
  vim.ui.input({ prompt = "Attach: ", completion = "file" }, function(input)
    if input and input ~= "" then
      tab:attach(input)
    end
  end)
end

return M
