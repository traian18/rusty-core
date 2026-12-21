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
    /// The output differs from what the first check printed.
    Changes,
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
        if given > 1 {
            return Err(
                "`check.until` takes one of `output_matches`, `output_not_matches` or `exit_code`."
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
            (_, _, Some(code)) => Self::ExitCode(code),
            _ => Self::Changes,
        })
    }

    /// Whether a check that printed `output` and exited with `exit_code` ends
    /// the wait; `first` is what the wait's first check printed.
    pub fn met(&self, output: &str, exit_code: Option<i64>, first: Option<&str>) -> bool {
        let output = output.trim_end();
        match self {
            Self::Matches(regex) => regex.is_match(output),
            Self::NotMatches(regex) => !regex.is_match(output),
            Self::ExitCode(code) => exit_code == Some(*code),
            Self::Changes => first.is_some_and(|first| first.trim_end() != output),
        }
    }

    /// The condition in words, for the result.
    pub fn describe(&self) -> String {
        match self {
            Self::Matches(regex) => format!("the output matches /{}/", regex.as_str()),
            Self::NotMatches(regex) => format!("the output no longer matches /{}/", regex.as_str()),
            Self::ExitCode(code) => format!("the command exits with code {code}"),
            Self::Changes => "the output changes".into(),
        }
    }
}
