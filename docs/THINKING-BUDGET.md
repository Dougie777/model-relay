# Thinking Budget: `reasoning_budget_tokens`

Operator guide to the per-request thinking-token budget on OpenMyToken's
OpenAI-compatible API.

## What it is

Thinking models (Qwen4-style) emit a hidden reasoning phase — "thinking" —
before they write the visible answer. `reasoning_budget_tokens` is a
**per-request SOFT cap** on how many tokens the model may spend on that
hidden reasoning.

- Accepted **top-level in the request body** of `POST /v1/chat/completions`
  (the `/fast/`, `/slow/`, and `/own/` variants behave identically).
- The relay forwards your request body through untouched, so the budget is
  enforced by the inference backend on the machine that serves the request.
- It only means something for thinking models; for models without a
  reasoning phase the field has no effect.

## Accepted field names

The canonical name is `reasoning_budget_tokens`. The backend also accepts
these aliases, checked in priority order (first one present wins):

1. `reasoning_budget_tokens`
2. `reasoning_budget`
3. `thinking_token_budget`
4. `thinking_budget`
5. `thinking_budget_tokens`

A positive integer (for example `1024` or `3072`) sets the soft cap.
`0` or absent means **no cap** — the model thinks for as long as it wants.

## What happens at the cap

- The cap is soft, not a hard cutoff. When the model runs up against the
  budget, the server injects a short wrap-up line, closes the thinking
  phase, and the answer continues in `content`.
- **The budget never caps the answer.** The visible response is not
  truncated by `reasoning_budget_tokens`.
- Answer length is bounded separately by the standard `max_tokens` field.

## Precedence and defaults

- A per-request field overrides any server-side default.
- As of December 25, 2026, fleet nodes **no longer set a node-wide default**
  — the budget is request-only. Omit the field and you get uncapped
  thinking.
- Independently of the budget, server-side `reasoning_loop_recovery` remains
  enabled on fleet nodes as a safety net against circling (runaway thinking
  loops). It is not a budget; it only breaks pathological loops.

## Usage

### curl

```bash
curl -s https://openmytoken.com/v1/chat/completions \
  -H "Authorization: Bearer ***" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "qwen4-35b-a3b-ud-iq4_xs",
    "messages": [{"role": "user", "content": "Prove that there are infinitely many primes."}],
    "reasoning_budget_tokens": 3072,
    "max_tokens": 1024
  }'
```

### OpenAI Python SDK

The field is not part of the OpenAI spec, so send it through `extra_body`:

```python
from openai import OpenAI

client = OpenAI(base_url="https://openmytoken.com/v1", api_key="***")

resp = client.chat.completions.create(
    model="qwen4-35b-a3b-ud-iq4_xs",
    messages=[{"role": "user", "content": "Prove that there are infinitely many primes."}],
    max_tokens=1024,
    extra_body={"reasoning_budget_tokens": 3072},
)
print(resp.choices[0].message.content)
```

### Hermes-agent custom provider

```yaml
# config.yaml — OpenMyToken custom provider with a per-request thinking budget
custom_providers:
  - name: OpenMyToken
    base_url: https://openmytoken.com/v1
    api_key: ***
    extra_body:
      reasoning_budget_tokens: 3072
```

Then select that provider for your session (`/model custom:openmytoken`, or
an alias pointing at it); every turn sent to the provider carries the budget.
`extra_body` is merged verbatim into the chat-completions request, so any
other backend-specific fields can ride along the same way.

## Notes

- The budget applies to streaming and non-streaming requests alike.
- Reasoning tokens the model does use still count toward
  `usage.completion_tokens` (and the contribution ledger).
- Faster answers on hard problems? Lower the budget. Deeper thinking for a
  one-off? Raise it or leave it out.
