//! Errors as logs and the core show them: with every cause, so a library
//! error that wraps the server's answer (`IQ request failed` around
//! `code=…, text='…'`) says what WhatsApp actually said.

use std::error::Error;

/// `error` and each of its causes, `: `-separated.
pub fn full(error: &(dyn Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Outer(std::io::Error);

    impl std::fmt::Display for Outer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("IQ request failed")
        }
    }

    impl Error for Outer {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn every_cause_is_shown() {
        let error = Outer(std::io::Error::other("code=403, text='forbidden'"));
        assert_eq!(
            full(&error),
            "IQ request failed: code=403, text='forbidden'"
        );
    }
}
