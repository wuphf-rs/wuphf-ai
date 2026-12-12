-- Chats and messages as nvim-ui components. No editor calls beyond building
-- components, so it is tested headless.
--
-- A message is `HH:MM sender: text`; further text lines and attachments are
-- indented to where the text starts. The history window wraps with
-- `breakindentopt=list:-1` and `formatlistpat` = `M.HEADER_PATTERN`, so a
-- wrapped first line also continues under the text.

local Component = require("nvim-ui").Component
local col, row, text = Component.col, Component.row, Component.text

local M = {}

--- Matches a message's `time sender: ` prefix (the time has no spaces).
M.HEADER_PATTERN = [[^\S\+ [^:]\{-1,}: ]]

local function display_width(s)
  return vim.fn.strdisplaywidth(s)
end

function M.human_size(bytes)
  if not bytes then
    return nil
  end
  local units = { "B", "KB", "MB", "GB" }
  local size, unit = bytes, 1
  while size >= 1024 and unit < #units do
    size = size / 1024
    unit = unit + 1
  end
  if unit == 1 then
    return ("%d B"):format(size)
  end
  return ("%.1f %s"):format(size, units[unit])
end

function M.day_of(ts_ms)
  return os.date("%Y-%m-%d", math.floor((ts_ms or 0) / 1000))
end

function M.sender_of(message)
  if message.direction == "outgoing" then
    return "you"
  end
  return message.sender_name or message.participant or message.sender or "?"
end

local function snippet(s, width)
  s = (s or ""):gsub("%s+", " ")
  if vim.fn.strchars(s) > width then
    return vim.fn.strcharpart(s, 0, width - 1) .. "…"
  end
  return s
end

--- A day separator.
function M.day(ts_ms, hl)
  local day = M.day_of(ts_ms)
  local label = os.date("%a %d %b %Y", math.floor((ts_ms or 0) / 1000))
  return row.tag({ kind = "day", day = day })({ text.highlight(hl.Day)("── " .. label .. " ──") })
end

local function attachment_row(attachment, indent, hl, tag)
  local parts = { attachment.file_name or attachment.kind or "file" }
  if attachment.kind and attachment.file_name then
    parts[#parts + 1] = attachment.kind
  end
  parts[#parts + 1] = M.human_size(attachment.size_bytes)
  return row.tag(tag)({
    text(indent),
    text.highlight(hl.Attachment)("📎 " .. table.concat(vim.tbl_filter(function(p)
      return p ~= nil
    end, parts), " · ")),
  })
end

--- The lines of a message body: the header line with the first text line,
--- then the rest, indented under it.
local function body_rows(time, sender, sender_hl, body, body_hl, hl)
  local prefix = time .. " " .. sender .. ": "
  local indent = string.rep(" ", display_width(prefix))
  local lines = vim.split(body or "", "\n", { plain = true })
  local rows = {
    row({
      text.highlight(hl.Time)(time .. " "),
      text.highlight(sender_hl)(sender),
      text(": "),
      text.highlight(body_hl)(lines[1]),
    }),
  }
  for i = 2, #lines do
    rows[#rows + 1] = row({ text(indent), text.highlight(body_hl)(lines[i]) })
  end
  return rows, indent
end

--- ctx: { hl, time_format, lookup = function(id) -> message|nil }
function M.message(message, ctx)
  local hl = ctx.hl
  local time = os.date(ctx.time_format or "%H:%M", math.floor((message.timestamp_ms or 0) / 1000))
  local sender = M.sender_of(message)
  local sender_hl = message.direction == "outgoing" and hl.Outgoing or hl.Sender
  local body_hl = message.deleted and hl.Deleted or nil
  local rows, indent = body_rows(time, sender, sender_hl, message.text, body_hl, hl)
  for _, attachment in ipairs(message.attachments or {}) do
    rows[#rows + 1] = attachment_row(attachment, indent, hl, {
      kind = "attachment",
      media_id = attachment.media_id,
      file_name = attachment.file_name,
      mime_type = attachment.mime_type,
      size_bytes = attachment.size_bytes,
      attachment_kind = attachment.kind,
    })
  end

  local marks = {}
  if message.edited and not message.deleted then
    marks[#marks + 1] = { " (edited)", hl.Edited }
  end
  if message.deleted then
    marks[#marks + 1] = { " (deleted)", hl.Edited }
  end

  local node = col.tag({ kind = "message", key = message.key, id = message.platform_message_id })
  if #marks > 0 then
    node = node.virt_text(marks)
  end
  if message.reply_to then
    local target = ctx.lookup and ctx.lookup(message.reply_to)
    local quoted = target and (M.sender_of(target) .. ": " .. snippet(target.text or "[attachment]", 60))
      or "(earlier message)"
    node = node.virt_lines_above({ { { "  ↪ " .. quoted, hl.Reply } } })
  end
  return node(rows)
end

--- A send not yet echoed: dim, with a failure note when it failed.
function M.pending(pending, ctx)
  local hl = ctx.hl
  local time = os.date(ctx.time_format or "%H:%M", math.floor((pending.created_ms or 0) / 1000))
  local rows, indent = body_rows(time, "you", hl.Pending, pending.text, hl.Pending, hl)
  for _, file in ipairs(pending.files or {}) do
    rows[#rows + 1] = attachment_row({ file_name = vim.fn.fnamemodify(file, ":t") }, indent, hl, { kind = "pending_file" })
  end
  local node = col.tag({ kind = "pending", ref = pending.ref })
  if pending.state == "failed" then
    node = node.virt_text({ { " ✗ " .. (pending.error or "failed") .. " (R retry, x dismiss)", hl.Failed } })
  end
  return node(rows)
end

--- Components for `messages` (oldest first) following `previous` (the message
--- above them, or nil): a day separator wherever the day changes.
function M.messages_after(previous, messages, ctx)
  local out = {}
  local day = previous and M.day_of(previous.timestamp_ms)
  for _, message in ipairs(messages) do
    local d = M.day_of(message.timestamp_ms)
    if d ~= day then
      out[#out + 1] = M.day(message.timestamp_ms, ctx.hl)
      day = d
    end
    out[#out + 1] = M.message(message, ctx)
  end
  return out
end

--- The whole history: messages, then pending sends.
function M.history(messages, pendings, ctx)
  local out = M.messages_after(nil, messages, ctx)
  for _, pending in ipairs(pendings or {}) do
    out[#out + 1] = M.pending(pending, ctx)
  end
  return out
end

--- ctx: { hl, icons, open_key, unread = {}, mutes = {} }
function M.chat(chat, ctx)
  local hl = ctx.hl
  local unread = ctx.unread[chat.key]
  local muted = ctx.mutes[chat.key]
  local is_open = chat.key == ctx.open_key
  local name = chat.title or chat.chat_id
  local parts = {
    text(is_open and "▶ " or "  "),
    text.highlight(hl.Platform)((ctx.icons[chat.platform] or ctx.icons.unknown or "?") .. " "),
    text.highlight(is_open and hl.OpenChat or (muted and hl.MutedChat or nil))(name),
  }
  if unread and unread > 0 then
    parts[#parts + 1] = text.highlight(muted and hl.MutedChat or hl.Unread)((" (%d)"):format(unread))
  end
  if muted then
    parts[#parts + 1] = text.highlight(hl.MutedChat)(" ∅")
  end
  if chat.last_message_preview and chat.last_message_preview ~= "" then
    parts[#parts + 1] = text.highlight(hl.ChatPreview)("  " .. snippet(chat.last_message_preview, 40))
  end
  return row.tag({ kind = "chat", key = chat.key })(parts)
end

return M
