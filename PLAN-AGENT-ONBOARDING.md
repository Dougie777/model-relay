# OpenMyToken Agent Onboarding Plan

## Goal
Enable users to onboard their AI agent to manage their OpenMyToken account (create servers, register workers, view usage) via two paths:
1. **Agent-first**: User tells agent "add my server" → agent signs up with email → user verifies email → agent gets API key
2. **Human-first**: User creates account on website → logs in → clicks "Connect Agent" button → copies API key + instructions prompt

Both paths require proving email ownership. No passwords shared with agents.

## Requirements (from Doug's feedback)
- ✅ Dead simple — one command or copy-paste prompt
- ✅ Both paths secure (email verification gate)
- ✅ Agent gets persistent API key (not temporary token) — lives until revoked
- ✅ Ready-made prompt shown when user copies key: "Read openmytoken.com/docs/agents.md and register my server using this key: [KEY]"
- ✅ Link to bot instructions embedded with token generation surface

## Implementation Steps

### Phase 1: Backend API endpoints (Rust)
**Files**: `src/app/dashboard.rs`, `src/owners.rs`, `src/keys.rs`

1. **Add `/api/signup-agent` endpoint** — agent calls this with email + password, returns verification token (email sent to user)
   - Input: `{ "email": "...", "password": "***" }`
   - Output: `{ "ok": true, "verification_sent": true, "message": "Check your email..." }`
   - Uses existing `registry.signup()` which already sends verification email

2. **Add `/api/verify-email-code` endpoint** — user enters 6-digit code from email instead of clicking link
   - Input: `{ "email": "...", "code": "***" }`
   - Output: `{ "ok": true, "owner": "username", "session": "cookie-value" }`
   - Need to add `verification_code` field to owners registry (short-lived, 10 min TTL)

3. **Add `/api/agent-key` endpoint** — agent exchanges verified session for API key
   - Input: `{ "owner": "username", "label": "my-agent" }`
   - Output: `{ "key_id": "...", "secret": "relay-...", "instructions_url": "https://openmytoken.com/docs/agents.md" }`
   - Requires authenticated session (cookie or existing API key)

4. **Update `/api/status` response** — include `agent_instructions_url` field for frontend to display

### Phase 2: Frontend UI changes (HTML/JS)
**Files**: `static/index.html`, `static/relay.js`

1. **Add "Connect Your Agent" button** on dashboard (after login)
   - Shows modal with two tabs: "Copy API Key" and "Email Code Verification"
   
2. **Tab 1: Copy API Key**
   - User clicks "Generate New Key" → creates key via `/api/keys`
   - Displays key + ready-made prompt: "Read openmytoken.com/docs/agents.md and register my server using this key: [KEY]"
   - Copy button for both key and prompt

3. **Tab 2: Email Code Verification** (for agent-first path)
   - User enters email → system sends code
   - User pastes code back → system verifies and creates session
   - Shows same "Copy API Key" panel after verification

### Phase 3: Documentation (`docs/agents.md`)
**File**: `docs/agents.md` (new)

Write machine-readable instructions for agents:
- How to sign up via `/api/signup-agent`
- How to verify email code via `/api/verify-email-code`
- How to use API key for worker registration
- Example curl commands
- Error handling patterns

### Phase 4: Testing
**Files**: `tests/owners.rs`, `tests/relay_e2e.rs`

1. **Unit tests** (`tests/owners.rs`)
   - Test signup with email → verification code generated
   - Test verify-email-code endpoint
   - Test agent-key creation after verification

2. **E2E tests** (`tests/relay_e2e.rs`)
   - Full flow: signup → verify → create key → use key for worker registration
   - Edge cases: expired codes, duplicate emails, invalid keys

### Phase 5: Deployment
- Build on Mac with zig cross-compile
- Deploy to cp-clawd server
- Verify live endpoints work
- Test with real email inbox (doug@collinspainting.ca)

## Edge Cases to Handle
1. **Expired verification codes** — return clear error, allow resend
2. **Duplicate email signup** — return 409 conflict, suggest login or password reset
3. **Invalid/expired API keys** — return 401 with helpful message
4. **Rate limiting** — prevent abuse of signup endpoint (maybe 3 per hour per IP?)
5. **Legacy accounts without email** — ensure they can still log in (email_verified: None case)
6. **Agent loses key** — user can generate new key from dashboard, old keys remain valid until revoked

## Security Considerations
- ✅ Email verification proves human ownership before giving agent access
- ✅ API keys are scoped to owner (can't create keys for others)
- ✅ Keys are hashed in database (only secret shown once at creation)
- ✅ Sessions expire after 24 hours (configurable?)
- ❌ NO password sharing with agents (Dec 16 doctrine: "the login token thing is a disaster")

## Success Criteria
- [ ] User can tell agent "add my server" and agent completes setup unattended
- [ ] User can manually create account, log in, click button, copy key + prompt
- [ ] All tests pass (unit + e2e)
- [ ] Live deployment verified with real email verification
- [ ] Documentation is clear and machine-readable

## Timeline Estimate
- Phase 1 (backend): 2-3 hours
- Phase 2 (frontend): 1-2 hours  
- Phase 3 (docs): 30 min
- Phase 4 (tests): 1-2 hours
- Phase 5 (deploy): 30 min
**Total**: ~6-8 hours focused work

## Next Steps
1. Start with Phase 1 — add the three new API endpoints
2. Write unit tests as we go
3. Move to frontend once backend is solid
4. Deploy and test end-to-end