//! Matching words to approach guides without a model: term overlap for a
//! described situation, edit distance for a mistyped id. Pure functions.

use rusty_protocol::approaches::ApproachGuide;

/// Words too common to tell guides apart.
const STOP_WORDS: [&str; 24] = [
    "the", "and", "for", "with", "that", "this", "you", "are", "was", "but", "not", "from", "have",
    "has", "into", "when", "what", "how", "why", "can", "keeps", "still", "after", "some",
];
/// Words at least this long also match on their first letters, so `failing`
/// meets `failure` and `refactoring` meets `refactor`.
const STEM_MIN: usize = 5;
const STEM_LEN: usize = 5;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.len() >= 3 && !STOP_WORDS.contains(&word.as_str()))
        .collect()
}

fn same_word(a: &str, b: &str) -> bool {
    a == b
        || (a.len() >= STEM_MIN
            && b.len() >= STEM_MIN
            && a.chars().take(STEM_LEN).eq(b.chars().take(STEM_LEN)))
}

fn overlap(query: &[String], field: &str) -> usize {
    let field = words(field);
    query
        .iter()
        .filter(|word| field.iter().any(|other| same_word(word, other)))
        .count()
}

/// Up to `limit` guides that share words with `situation`, best first.
/// The id, title and "use when" line weigh twice as much as trigger names.
/// Ties keep the index's order (priority, then id).
pub fn rank<'a>(
    guides: &'a [ApproachGuide],
    situation: &str,
    limit: usize,
) -> Vec<&'a ApproachGuide> {
    let query = words(situation);
    if query.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, usize, &ApproachGuide)> = guides
        .iter()
        .enumerate()
        .map(|(order, guide)| {
            let named = format!("{} {} {}", guide.id, guide.title, guide.use_when);
            let triggers = guide
                .triggers
                .iter()
                .map(|trigger| trigger.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            let score = 2 * overlap(&query, &named) + overlap(&query, &triggers);
            (score, order, guide)
        })
        .filter(|(score, _, _)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, guide)| guide)
        .collect()
}

/// The `limit` ids closest to `wanted` by edit distance, closest first.
pub fn closest_ids<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    wanted: &str,
    limit: usize,
) -> Vec<&'a str> {
    let wanted = wanted.trim().to_lowercase();
    let mut scored: Vec<(usize, &str)> = ids
        .into_iter()
        .map(|id| (distance(&wanted, id), id))
        .collect();
    scored.sort();
    scored.into_iter().take(limit).map(|(_, id)| id).collect()
}

/// Levenshtein distance over characters.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, a_char) in a.chars().enumerate() {
        let mut current = vec![i + 1; b.len() + 1];
        for (j, b_char) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(a_char != *b_char);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        previous = current;
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use rusty_protocol::approaches::{ApproachSource, ApproachTrigger};

    use super::*;

    fn guide(id: &str, use_when: &str, triggers: &[&str]) -> ApproachGuide {
        ApproachGuide {
            id: id.into(),
            version: 1,
            title: id.replace('-', " "),
            use_when: use_when.into(),
            triggers: triggers
                .iter()
                .map(|t| t.parse::<ApproachTrigger>().unwrap())
                .collect(),
            languages: Vec::new(),
            paths: Vec::new(),
            priority: 50,
            source: ApproachSource::Bundled,
            body: String::new(),
            tokens: 0,
            hash: String::new(),
        }
    }

    fn guides() -> Vec<ApproachGuide> {
        vec![
            guide(
                "debug-failing-check",
                "A test or build keeps failing after a fix attempt",
                &["signal:checks_without_progress"],
            ),
            guide(
                "split-long-function",
                "A function is over a size or complexity limit",
                &["guideline:limits"],
            ),
            guide(
                "investigate-performance",
                "Something is too slow or uses too much memory",
                &[],
            ),
        ]
    }

    #[test]
    fn ranks_by_shared_words_and_stems() {
        let guides = guides();
        let found = rank(
            &guides,
            "my unit tests are failing again after I changed the parser",
            3,
        );
        assert_eq!(found[0].id, "debug-failing-check");
        let found = rank(&guides, "the request is slow and memory grows", 3);
        assert_eq!(found[0].id, "investigate-performance");
        let found = rank(&guides, "this function is too complex to shorten", 3);
        assert_eq!(found[0].id, "split-long-function");
    }

    #[test]
    fn nothing_in_common_finds_nothing() {
        assert!(rank(&guides(), "write a poem", 3).is_empty());
        assert!(rank(&guides(), "", 3).is_empty());
    }

    #[test]
    fn respects_the_limit() {
        let guides = guides();
        assert_eq!(
            rank(&guides, "failing slow function limit memory test", 2).len(),
            2
        );
    }

    #[test]
    fn closest_ids_survive_typos() {
        let ids = [
            "debug-failing-check",
            "split-long-function",
            "refactor-safely",
        ];
        assert_eq!(
            closest_ids(ids, "debug-failing-test", 1),
            vec!["debug-failing-check"]
        );
        assert_eq!(
            closest_ids(ids, "Refactor-Safe", 1),
            vec!["refactor-safely"]
        );
        assert_eq!(closest_ids(ids, "x", 5).len(), 3);
    }
}
