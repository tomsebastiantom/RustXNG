//! Per-engine batch relevance gate.
//!
//! This is the lexical check used by noisy HTML/MCP engines: a batch is
//! rejected when too few results share query words, too few query tokens are
//! matched, or no strong query token appears in a title. It is intentionally
//! opt-in per engine; semantic providers should not use it.

use std::collections::BTreeSet;

use crate::engine::EngineItem;

const MIN_RESULT_SHARE: usize = 3;

/// Tokens used by the batch gate.
///
/// ASCII words of two or more characters are kept (including numbers), and
/// runs of CJK characters contribute bigrams. The source implementation uses
/// the same split, which lets the port keep its behavior.
pub fn query_overlap_tokens(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let mut tokens = BTreeSet::new();
    for word in lower.split(|character: char| !character.is_ascii_alphanumeric()) {
        if word.chars().count() >= 2 {
            tokens.insert(word.to_string());
        }
    }
    let mut run = Vec::new();
    for character in lower.chars() {
        if is_cjk(character) {
            run.push(character);
        } else {
            add_cjk_bigrams(&run, &mut tokens);
            run.clear();
        }
    }
    add_cjk_bigrams(&run, &mut tokens);
    tokens.into_iter().collect()
}

fn add_cjk_bigrams(run: &[char], tokens: &mut BTreeSet<String>) {
    for pair in run.windows(2) {
        tokens.insert(pair.iter().collect());
    }
}

fn is_cjk(character: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&character)
}

/// Return false when a non-empty engine batch is clearly unrelated.
///
/// An empty result list is not rejected here. The caller already handles empty
/// engines through the normal resting/failure path, and engines may legitimately
/// return answers or infoboxes without a result array.
pub fn looks_relevant(query: &str, items: &[EngineItem]) -> bool {
    let results: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            EngineItem::Result(result) => Some(result),
            _ => None,
        })
        .collect();
    if results.is_empty() {
        return true;
    }

    let tokens = query_overlap_tokens(query);
    if tokens.is_empty() {
        return true;
    }
    let strong: Vec<&String> = tokens
        .iter()
        .filter(|token| !token.chars().all(|character| character.is_ascii_digit()))
        .collect();
    let usable: Vec<&String> = if strong.is_empty() {
        tokens.iter().collect()
    } else {
        strong.clone()
    };
    let title_tokens: Vec<&String> = {
        let filtered: Vec<&String> = strong
            .iter()
            .copied()
            .filter(|token| token.chars().count() >= 4 || token.chars().any(is_cjk))
            .collect();
        if filtered.is_empty() {
            usable.to_vec()
        } else {
            filtered
        }
    };

    let mut relevant = 0usize;
    let mut matched = BTreeSet::new();
    let mut title_matched = BTreeSet::new();
    for result in &results {
        let title = result.title.to_lowercase();
        let haystack = format!(
            "{} {} {}",
            title,
            result.content.to_lowercase(),
            result.url.to_lowercase()
        );
        let hits: Vec<&String> = usable
            .iter()
            .copied()
            .filter(|token| haystack.contains(token.as_str()))
            .collect();
        if !hits.is_empty() {
            relevant += 1;
            for token in hits {
                matched.insert(token.to_string());
            }
            for token in &title_tokens {
                if title.contains(token.as_str()) {
                    title_matched.insert(token.to_string());
                }
            }
        }
    }

    let required = results.len().div_ceil(MIN_RESULT_SHARE).max(1);
    if relevant < required {
        return false;
    }
    let enough_tokens = matched.len() >= usable.len().min(2) || matched.len() * 2 >= usable.len();
    enough_tokens && !title_matched.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::util::ResultBuilder;

    fn item(title: &str, content: &str, url: &str) -> EngineItem {
        ResultBuilder::new(url, title).content(content).build()
    }

    #[test]
    fn tokenization_keeps_numbers_and_cjk_bigrams() {
        let tokens = query_overlap_tokens("React 19 release_notes 東京");
        assert!(tokens.contains(&"react".to_string()));
        assert!(tokens.contains(&"19".to_string()));
        assert!(tokens.contains(&"release".to_string()));
        assert!(tokens.contains(&"notes".to_string()));
        assert!(tokens.contains(&"東京".to_string()));
    }

    #[test]
    fn rejects_a_batch_with_no_query_overlap() {
        let items = vec![
            item(
                "How to get help in Windows",
                "Microsoft Support",
                "https://support.microsoft.com/a",
            ),
            item(
                "Windows 11 location services",
                "Enable or disable",
                "https://example.test/windows",
            ),
            item(
                "Install VBScript",
                "Windows feature",
                "https://example.test/script",
            ),
            item(
                "About Get Help",
                "Microsoft support",
                "https://support.microsoft.com/get-help",
            ),
        ];
        assert!(!looks_relevant("kubernetes pod crashloopbackoff", &items));
    }

    #[test]
    fn passes_a_mixed_batch_that_matches_the_shared_query_words() {
        let mut items = vec![
            item("React", "The library for web UIs", "https://react.dev/"),
            item(
                "React v19",
                "Release notes",
                "https://react.dev/blog/react-19",
            ),
        ];
        for index in 0..4 {
            items.push(item(
                "GitLab 19 release notes",
                "Product release",
                &format!("https://example.test/release-{index}"),
            ));
        }
        assert!(looks_relevant("React 19 release notes", &items));
    }

    #[test]
    fn empty_and_symbol_only_batches_are_left_to_the_normal_paths() {
        assert!(looks_relevant("rust", &[]));
        assert!(looks_relevant(
            "!!!",
            &[item("Anything", "", "https://example.test")]
        ));
    }

    #[test]
    fn a_cjk_query_uses_its_bigrams() {
        let items = vec![
            item("東京の天気", "週間予報", "https://example.test/tokyo"),
            item("東京駅", "交通情報", "https://example.test/station"),
        ];
        assert!(looks_relevant("東京 天気", &items));
        assert!(!looks_relevant(
            "東京 天気",
            &[
                item("大阪城", "観光情報", "https://example.test/castle"),
                item("大阪駅", "交通情報", "https://example.test/station"),
            ]
        ));
    }
}
