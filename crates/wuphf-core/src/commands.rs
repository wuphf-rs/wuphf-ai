//! The owner's commands typed in a mirror topic (`/status`, `/resync`): one
//! parser, so every command reads the same way. A command is `/word`, then
//! optionally `!`, optionally `@bot` (Telegram appends the bot's name in
//! groups), and text after a space. Words compare case-insensitively.

/// One parsed command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwnerCommand<'a> {
    /// The word, as typed (compare with [`OwnerCommand::is`]).
    pub word: &'a str,
    /// A `!` after the word.
    pub bang: bool,
    /// The text after the command, trimmed; empty when none.
    pub rest: &'a str,
}

impl OwnerCommand<'_> {
    /// Whether this is the command `word`.
    pub fn is(&self, word: &str) -> bool {
        self.word.eq_ignore_ascii_case(word)
    }
}

/// The command `text` is, if it is one.
pub(crate) fn owner_command(text: &str) -> Option<OwnerCommand<'_>> {
    let body = text.trim_start().strip_prefix('/')?;
    let (head, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
    let head = head.split_once('@').map_or(head, |(word, _)| word);
    let (word, bang) = match head.strip_suffix('!') {
        Some(word) => (word, true),
        None => (head, false),
    };
    (!word.is_empty()).then(|| OwnerCommand {
        word,
        bang,
        rest: rest.trim(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_the_same_way() {
        let parsed = |text| owner_command(text).map(|c| (c.word, c.bang, c.rest));
        assert_eq!(parsed("/resync"), Some(("resync", false, "")));
        assert_eq!(parsed("  /Resync all "), Some(("Resync", false, "all")));
        assert_eq!(
            parsed("/status! hello there"),
            Some(("status", true, "hello there"))
        );
        assert_eq!(
            parsed("/status@wuphf_bot hi"),
            Some(("status", false, "hi"))
        );
        assert_eq!(parsed("resync"), None);
        assert_eq!(parsed("/"), None);
        assert!(owner_command("/RESYNC").unwrap().is("resync"));
    }
}
