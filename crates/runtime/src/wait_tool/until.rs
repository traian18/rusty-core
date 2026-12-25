//! When a wait with a check may stop: the condition on the check's output.

use regex::Regex;

/// The condition a check's result must meet for the wait to end.
#[derive(Debug, Clone)]
pub enum Until {
    /// The output (trailing whitespace removed) matches.
    Matches(Regex),
    /// The output no longer matches.
    NotMatches(Regex),
    /// The command exits with this code.
    ExitCode(i64),
}

impl Until {
    pub(super) fn parse(
        matches: Option<String>,
        not_matches: Option<String>,
        exit_code: Option<i64>,
    ) -> Result<Self, String> {
        let given = [
            matches.is_some(),
            not_matches.is_some(),
            exit_code.is_some(),
        ]
        .iter()
        .filter(|given| **given)
        .count();
        if given != 1 {
            return Err(
                "`check.until` needs exactly one of `output_matches`, `output_not_matches` or `exit_code`: what the check shows once the work is done."
                    .into(),
            );
        }
        let regex = |pattern: String| {
            Regex::new(&pattern).map_err(|error| {
                format!(
                    "`check.until` pattern `{pattern}` is not a valid regular expression: {error}"
                )
            })
        };
        Ok(match (matches, not_matches, exit_code) {
            (Some(pattern), _, _) => Self::Matches(regex(pattern)?),
            (_, Some(pattern), _) => Self::NotMatches(regex(pattern)?),
            (_, _, code) => Self::ExitCode(code.unwrap_or_default()),
        })
    }

    /// Whether a check that printed `output` and exited with `exit_code` ends
    /// the wait.
    pub fn met(&self, output: &str, exit_code: Option<i64>) -> bool {
        let output = output.trim_end();
        match self {
            Self::Matches(regex) => regex.is_match(output),
            Self::NotMatches(regex) => !regex.is_match(output),
            Self::ExitCode(code) => exit_code == Some(*code),
        }
    }

    /// Whether a non-zero `exit_code` means the check itself went wrong: a
    /// condition on the output says nothing about the code, and a command that
    /// keeps failing (not signed in, no such run) would otherwise be waited on.
    pub fn is_failure(&self, exit_code: Option<i64>) -> bool {
        !matches!(self, Self::ExitCode(_)) && exit_code.is_some_and(|code| code != 0)
    }

    /// The condition in words, for the result.
    pub fn describe(&self) -> String {
        match self {
            Self::Matches(regex) => format!("the output matches /{}/", regex.as_str()),
            Self::NotMatches(regex) => format!("the output no longer matches /{}/", regex.as_str()),
            Self::ExitCode(code) => format!("the command exits with code {code}"),
        }
    }
}
