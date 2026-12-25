//! Prefix-match routing: score each worker by how much of the incoming
//! conversation its last completed request already shares, from the very
//! first message. The worker with the longest matching prefix is the one
//! whose backend KV cache can reuse the most prefill — so it wins, even
//! when another worker is marginally faster or less loaded.
//!
//! Rules (from the routing policy):
//! - Compare parsed messages from index zero; stop at the first difference.
//!   Later matches never restore a broken prefix.
//! - Deep equality on whole messages: roles, exact text, structured content,
//!   tool calls and IDs. Whitespace and array order preserved; JSON object
//!   key order ignored (serde_json Value equality already does this).
//! - Scope = (caller, model). A record from a different scope scores zero.
//! - Never log or store anything beyond the bounded per-worker record.

use serde_json::Value;

/// One bounded record per backend: the last successful request's messages
/// plus the assistant reply it produced, its scope, and when it was used.
#[derive(Debug, Clone)]
pub struct WorkerRecord {
    pub scope: (Option<String>, String),
    pub messages: Vec<Value>,
    pub reply: Option<Value>,
    pub dispatched: f64,
}

impl WorkerRecord {
    pub fn new(scope: (Option<String>, String), messages: Vec<Value>, reply: Option<Value>,
               dispatched: f64) -> Self {
        Self { scope, messages, reply, dispatched }
    }
}

/// Count consecutive equal whole messages from index zero. Stops at the
/// first difference or the end of either list. `reply` (when present) is
/// appended to the record's messages before comparison, so a follow-up
/// request that includes the previous assistant turn matches it.
pub fn matching_prefix(record: Option<&WorkerRecord>, messages: &[Value]) -> usize {
    let Some(record) = record else { return 0 };
    let mut stored: Vec<&Value> = record.messages.iter().collect();
    if let Some(reply) = &record.reply {
        stored.push(reply);
    }
    let mut count = 0;
    for (a, b) in stored.iter().zip(messages.iter()) {
        if a != &b {
            break;
        }
        count += 1;
    }
    count
}

/// Token-weighted prefix score: the same walk, scope, and stop-at-first-
/// difference semantics as [`matching_prefix`], but each matched whole
/// message contributes its ESTIMATED token count — the serialized JSON
/// length divided by four, minimum one — instead of a flat 1. A single big
/// system prompt (several KB) therefore outweighs a handful of tiny
/// messages: the KV cache it can reuse is what matters, not the message
/// count. Used by the scheduler's worker ranking.
pub fn matching_prefix_tokens(record: Option<&WorkerRecord>, messages: &[Value]) -> usize {
    let Some(record) = record else { return 0 };
    let mut stored: Vec<&Value> = record.messages.iter().collect();
    if let Some(reply) = &record.reply {
        stored.push(reply);
    }
    let mut tokens = 0;
    for (a, b) in stored.iter().zip(messages.iter()) {
        if a != &b {
            break;
        }
        tokens += estimated_tokens(b);
    }
    tokens
}

/// Rough token estimate for one message: serialized JSON bytes / 4, at
/// least 1. Exactness does not matter — only the ranking between records.
fn estimated_tokens(message: &Value) -> usize {
    serde_json::to_string(message)
        .map(|s| s.len() / 4)
        .unwrap_or(1)
        .max(1)
}

/// Scope equality: same authenticated caller and same model. Model revision,
/// chat template, and tools are part of the request body, not the scope key
/// here — but a changed system prompt or tools array shows up as a message
/// difference and breaks the prefix naturally.
pub fn same_scope(record: Option<&WorkerRecord>, caller: Option<&str>, model: &str) -> bool {
    match record {
        Some(record) => record.scope.0.as_deref() == caller && record.scope.1 == model,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(msgs: Vec<Value>, reply: Option<Value>) -> WorkerRecord {
        WorkerRecord::new((Some("alice".into()), "m".into()), msgs, reply, 0.0)
    }

    #[test]
    fn example_red_blue_picks_the_three_match() {
        // A and B saw the same system prompt and question; A answered "red",
        // B answered "blue". Next request includes prompt, question, "blue",
        // and a follow-up. B matches 3, A matches 2 => B wins.
        let prompt = json!({"role": "system", "content": "sys"});
        let question = json!({"role": "user", "content": "q"});
        let a = record(vec![prompt.clone(), question.clone()], Some(json!({"role": "assistant", "content": "red"})));
        let b = record(vec![prompt.clone(), question.clone()], Some(json!({"role": "assistant", "content": "blue"})));
        let next = vec![prompt.clone(), question.clone(),
                        json!({"role": "assistant", "content": "blue"}),
                        json!({"role": "user", "content": "follow-up"})];
        assert_eq!(matching_prefix(Some(&a), &next), 2);
        assert_eq!(matching_prefix(Some(&b), &next), 3);
    }

    #[test]
    fn later_match_never_restores_broken_prefix() {
        let one = json!({"role": "user", "content": "one"});
        let two = json!({"role": "user", "content": "two"});
        let rec = record(vec![one.clone(), two.clone()], None);
        // second message differs, third matches — still stops at 1
        let incoming = vec![
            json!({"role": "user", "content": "one"}),
            json!({"role": "user", "content": "DIFFERENT"}),
            two.clone(),
        ];
        assert_eq!(matching_prefix(Some(&rec), &incoming), 1);
    }

    #[test]
    fn edited_and_truncated_history_score_low() {
        let msgs = vec![
            json!({"role": "user", "content": "a"}),
            json!({"role": "assistant", "content": "b"}),
            json!({"role": "user", "content": "c"}),
        ];
        let rec = record(msgs.clone(), None);
        // truncated
        assert_eq!(matching_prefix(Some(&rec), &msgs[..2]), 2);
        // edited middle
        let edited = vec![
            msgs[0].clone(),
            json!({"role": "assistant", "content": "B"}),
            msgs[2].clone(),
        ];
        assert_eq!(matching_prefix(Some(&rec), &edited), 1);
    }

    #[test]
    fn changed_system_prompt_breaks_at_zero() {
        let rec = record(vec![
            json!({"role": "system", "content": "old"}),
            json!({"role": "user", "content": "hi"}),
        ], None);
        let incoming = vec![
            json!({"role": "system", "content": "new"}),
            json!({"role": "user", "content": "hi"}),
        ];
        assert_eq!(matching_prefix(Some(&rec), &incoming), 0);
    }

    #[test]
    fn scope_isolation() {
        let rec = record(vec![json!({"role": "user", "content": "x"})], None);
        assert!(same_scope(Some(&rec), Some("alice"), "m"));
        assert!(!same_scope(Some(&rec), Some("bob"), "m"));
        assert!(!same_scope(Some(&rec), Some("alice"), "other-model"));
        assert!(!same_scope(None, Some("alice"), "m"));
    }

    #[test]
    fn key_order_insensitive_but_whitespace_sensitive() {
        let rec = record(vec![json!({"role": "user", "content": {"a": 1, "b": 2}})], None);
        assert_eq!(matching_prefix(Some(&rec), &[json!({"role": "user", "content": {"b": 2, "a": 1}})]), 1);
        assert_eq!(matching_prefix(Some(&rec), &[json!({"role": "user", "content": {"a": 1, "b": 2 }})]), 1);
        // whitespace preserved => different
        assert_eq!(matching_prefix(Some(&rec), &[json!({"role": "user", "content": "x "})])  , 0);
    }

    #[test]
    fn appended_tool_results_extend_the_match() {
        let rec = record(vec![
            json!({"role": "user", "content": "call tool"}),
            json!({"role": "assistant", "tool_calls": [{"id": "t1"}]}),
        ], Some(json!({"role": "tool", "tool_call_id": "t1", "content": "result"})));
        let incoming = vec![
            json!({"role": "user", "content": "call tool"}),
            json!({"role": "assistant", "tool_calls": [{"id": "t1"}]}),
            json!({"role": "tool", "tool_call_id": "t1", "content": "result"}),
            json!({"role": "user", "content": "next"}),
        ];
        assert_eq!(matching_prefix(Some(&rec), &incoming), 3);
    }

    #[test]
    fn identical_histories_and_empty_records() {
        let msgs = vec![json!({"role": "user", "content": "same"})];
        let rec = record(msgs.clone(), None);
        assert_eq!(matching_prefix(Some(&rec), &msgs), 1);
        assert_eq!(matching_prefix(None, &msgs), 0);
    }

    #[test]
    fn token_weighted_score_ranks_a_big_system_prompt_above_small_messages() {
        // Old-style (message count) a one-message match scores 1 while a
        // three-message match scores 3 — so a worker holding a tiny
        // three-message conversation would win. Token-weighted, the one
        // ~15KB system-prompt message (~3800 estimated tokens) outranks
        // three ~80-byte messages (~60 tokens): the reusable KV prefix is
        // what the score is for.
        let big = json!({"role": "system", "content": "x".repeat(15 * 1024)});
        let big_record = record(vec![big.clone()], None);
        let big_incoming = vec![big];
        let small = vec![
            json!({"role": "user", "content": "one two three four"}),
            json!({"role": "assistant", "content": "five six seven eight"}),
            json!({"role": "user", "content": "nine ten eleven twelve"}),
        ];
        let small_record = record(small.clone(), None);
        // Old-style counts: the small record "wins" 3 vs 1.
        assert_eq!(matching_prefix(Some(&big_record), &big_incoming), 1);
        assert_eq!(matching_prefix(Some(&small_record), &small), 3);
        // Token-weighted: the big single message wins.
        let big_tokens = matching_prefix_tokens(Some(&big_record), &big_incoming);
        let small_tokens = matching_prefix_tokens(Some(&small_record), &small);
        assert!(big_tokens > small_tokens,
            "one big message ({big_tokens} est. tokens) must out-rank three small ones ({small_tokens})");
        assert!(big_tokens > 2048, "the big system prompt clears the cold floor");
        assert!(small_tokens < 2048, "three tiny messages stay below it");
        // Both are always at least the matched messages' worth, never zero.
        assert_eq!(matching_prefix_tokens(None, &big_incoming), 0);
    }

    #[test]
    fn token_weighted_score_stops_at_the_first_difference() {
        // The same prefix discipline holds under token weighting: an edited
        // middle message or a truncated incoming history only scores the
        // messages that actually matched.
        let one = json!({"role": "user", "content": "one"});
        let two = json!({"role": "assistant", "content": "two"});
        let three = json!({"role": "user", "content": "three"});
        let rec = record(vec![one.clone(), two.clone(), three.clone()], None);
        // Full match.
        let full = matching_prefix_tokens(Some(&rec),
            &[one.clone(), two.clone(), three.clone()]);
        // Truncated incoming: only two messages count.
        let truncated = matching_prefix_tokens(Some(&rec), &[one.clone(), two.clone()]);
        assert!(full > truncated);
        // An incoming history that edits message two stops there: it scores
        // exactly the first message's tokens, whether or not message three
        // later matches again.
        let first_only = matching_prefix_tokens(Some(&rec), &[one.clone()]);
        assert_eq!(matching_prefix_tokens(Some(&rec),
            &[one.clone(), json!({"role": "assistant", "content": "TWO"}), three.clone()]),
            first_only);
        // Edited history: matches stop at the first difference (message 1).
        let edited = matching_prefix_tokens(Some(&rec),
            &[one.clone(), json!({"role": "assistant", "content": "EDIT"}), three.clone()]);
        assert!(edited < truncated);
        assert!(edited > 0);
    }
}
