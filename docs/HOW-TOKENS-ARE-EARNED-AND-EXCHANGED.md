# How Tokens Are Earned and Exchanged

A plain-language guide for OpenMyToken members. No engineering background needed.

## The one-minute version

OpenMyToken is an open network for sharing AI compute. As a member you can use:

- **Your own machines, always.** A node you connect is yours to use freely. No credits, no limits, no gate.
- **Other people's machines, when the network has room.** Any member in good standing can use spare network capacity.
- **Other people's machines, when the network is busy.** Then access is shared out fairly, based on contribution as described below.

Two different things are tracked for every member:

1. **Earned credits (exchange balance)** — the work your machines supplied to the network, minus the work the network supplied to you. This is an **owned, spendable balance and it never expires**.
2. **Capacity allowance (availability score)** — how reliably your machines have been ready to serve lately, over a rolling 7-day window, scored over the time since you joined (capped at 7 days) so new members are not penalized for the time before they joined. This is **permission to use computing capacity**, not money: it is not transferable and not withdrawable.

They are related but never mixed: **capacity allowance never turns into spendable credits**, and earned credits never boost your allowance share.

## How much can you use, and when?

### When the network is idle

Plenty of spare capacity and little demand: **you can use all of the unused spare capacity.** If you are the only person requesting, you get everything that is free — even if your exchange balance is negative.

### When the network is busy

If there is a queue, or every slot is filled, capacity is shared among the members who are **actively requesting it**, in proportion to their contribution:

- **Your share follows your availability score** (verified speed × time ready, scored over the time since you joined, capped at 7 days). A member offering twice the contribution potential gets roughly twice the capacity of a member offering one.
- **Your share is not a hard cap.** If another active requester cannot use all of theirs, you can use the rest. If you cannot use all of yours, the others can.
- **If you are the only one requesting, you can use all available capacity** — even with a negative balance.
- **Members who are not requesting hold no capacity.** They do not reserve anything.
- **Extra connections do not raise your share.** All of a member's nodes and requests count together.

Members with **legacy credits** (from the old system) hold a separate, uncapped entitlement. Those credits still work and are never converted into anything else.

Shares are recomputed at request boundaries: a running job is never cancelled to make room for a newcomer. The worst-case wait for a newcomer is bounded by the per-request time limit (300 seconds).

## The two measurements

### Availability score — "how reliable have you been lately?"

Every moment your node is **connected, not paused, and not suspended** adds to your score:

```text
availability score = verified speed × time ready   (scored over the time since you joined, capped at 7 days)
```

- Speed means the throughput your machine was actually measured at during that stretch (real chat jobs, not a one-shot benchmark probe).
- **New members are not penalized for the time before they joined.** Your score is normalized over the time since you joined (capped at 7 days): continuously online at a given speed for 30 minutes or 1 day scores the same 7-day-equivalent as a 7-day veteran at that speed. The first minute ramps up from there.
- **Offline time earns nothing.** Paused time — capacity you reserved for your own private use — earns nothing. Suspended time earns nothing.
- A short disconnect does not wipe your standing: you still count as online for **5 minutes** after your node's last active moment.
- A new speed measurement never rewrites older stretches — each moment is scored at the speed it actually ran at.

**What it earns you:** your Capacity Allowance — your proportional share of capacity when the network is busy, and the right to draw on network capacity at all (see "Your first day" below). The network-wide capacity figure your share multiplies uses measured speeds from real chat jobs, not benchmark probes. **What it never becomes:** spendable credits. It is permission, not currency: it cannot be transferred or withdrawn.

### Exchange balance — "what have you given, and what have you taken?"

Every completed job writes a matched pair of entries:

- The **provider** — the member whose machine served the job — gets **+credits**.
- The **requester** — the member who sent the request — gets **−credits**.

Your balance is the running total of everything ever recorded: **supplied − consumed**. **Earned credits never expire** — both sides of every exchange stay in your permanent ledger. It can go negative. A negative balance is **not a debt**: it is never collected, it does not block your use of spare capacity, and it does not reduce your allowance share. It simply means you have taken more than you gave so far.

**Serving yourself earns nothing:** if your own machine serves your own request, no credits move.

## The speed bar: how work is priced

Credits are priced against the network's current average speed — the **speed bar**. The bar is the average of daily network speeds over the trailing 30 days.

- Your machine running **at the bar** earns **1 credit per completion token** (a completion token is one token of the answer your machine generates).
- **Twice the bar** earns **2×**. Three times the bar is the cap.
- Very slow machines (under 10 tokens per second) still earn, valued at a 10 tok/s floor.

### Worked example

Suppose your node serves 1,000 completion tokens to another member:

- At bar speed: **+1,000 credit-units**.
- At 2× bar speed: **+2,000**.
- At 3× bar or faster: still **+3,000** (the cap).

The other member's balance moves the same amount negative. Every exchange is zero-sum: what one side earns, the other side spends.

## Your first day (the cold-start case)

### If you connect a node

You are in immediately:

- **You can use spare network capacity right away.** There is no waiting period.
- **Your availability score starts accruing right after verification.** The first verified moment counts from the start — there is no 7-day history requirement and no minimum, and your score is normalized over the time since you joined (capped at 7 days) so you are not penalized for the time before you joined.
- Your machine serving other members starts earning exchange credits at the speed-bar rate described above.

### If you have no node and no credits

The access gate rejects requests for network capacity with:

```text
403 no_contribution_access
"Contribution required: connect a verified node or earn exchange credits to use network capacity."
```

You stay rejected until one of these is true:

1. **You connect a verified node** — then you are contributing, and you are in.
2. **Your exchange balance is positive** — earned by supplying work, which in practice means from a connected node.
3. **You hold legacy credits** from the old system, or you have claimed the **one-time onboarding trial** — a fixed grant from the network trial pool, available once per account name.

Remember: your own machines are never gated. The gate only governs drawing on *other people's* capacity.

## How long until you can use more?

To grow your exchange balance you must **supply work**: your node has to generate tokens for other members. The rate is set by the speed bar:

- At bar speed, every token you supply is worth 1 credit-unit.
- At 2× bar, 2 credit-units. At 3× bar or faster, still 3.

**Worked example:** a node sustaining 20 tokens per second supplies 72,000 tokens per hour. If it runs at bar speed, that is **72,000 credit-units per hour** — and consuming is priced the same way, so it covers a lot of your own requests too.

Two things to know:

- **Earned credits are permanent.** Both sides of every exchange — the + and the − — stay in your ledger forever; nothing expires. There is no deadline to spend what you earn.
- **Consumption counts against you.** Supply 10,000 and consume 4,000 overall, and your balance is +6,000.

Your **availability** is what keeps rolling: as long as your node stays verified and ready, your score keeps accruing, but it only looks back 7 days, so a long pause lowers your Capacity Allowance. It is scored over the time since you joined (capped at 7 days), so a newcomer is not penalized for the time before it joined. Your earned credits are a permanent bank; your allowance reflects what you are offering right now.

## Where to see your own numbers

Your dashboard's **My stats → Contribution & exchange** card shows your live availability score, online status, exchange balance (with all-time supplied/consumed totals), reserved amounts, and legacy spendable balance. It also shows **uptime**: your total time online and eligible inside the rolling 7-day window, the possible time (time since you joined, capped at 7 days — time before you joined is never counted against you), and the resulting uptime percentage. The **Network right now** block shows the share of the network's throughput that is free right now and how many nodes have a free slot, alongside your fair-share capacity estimate (your availability share of the currently idle capacity). Admins also get a network-wide capacity panel (with live idle percentages) and a contribution table (with each member's uptime %).

## FAQ / edge cases

**My balance is negative. Am I in debt?**
No. Negative just means you have consumed more than you supplied so far. Nothing is collected, spare-capacity use is not blocked, and your allowance share is untouched.

**My node dropped offline for a minute. Did I lose my standing?**
You still count as online for 5 minutes after your node's last active moment. Reconnect and counting resumes.

**I paused my machine because I wanted to use it myself.**
Paused time earns nothing — capacity reserved for private use does not count. Bring it back online and earning resumes.

**Can I take my machine back while it is serving someone?**
The owner can reclaim their own node, but only when no other slot in the network can back the running job. The rest of the network is always tried first.

**How are newcomers treated when everyone is busy?**
New requesters get equal weight with everyone else when nobody has scores yet, and can use any share that active requesters are not using. Shares recompute at request boundaries; running jobs are never cancelled for a newcomer, and the worst-case wait is bounded by the 300-second per-request limit.

**Is anyone automatically blocked for gaming the system?**
Nothing is auto-blocked. An abuse monitor only *flags* patterns — reciprocal traffic rings between accounts, disposable accounts, replayed completion records — for human review.

**Can I farm credits by having accounts exchange work with each other?**
Self-service (your machine serving your own requests) earns nothing, and reciprocal patterns get flagged. Either way, a large balance does not buy extra capacity when the network is busy — sharing is proportional to verified contribution, not to credits held.

**Do old purchased or earned credits still work?**
Yes. Legacy credits are a separate, permanent entitlement. They are still honored at the gate and in scheduling, and they are never converted into exchange credits.

**Are these numbers fixed?**
The defaults are: a 7-day rolling availability window, permanent earned credits, a 5-minute disconnect grace, and a 300-second per-request limit. Admins can tune the availability window and the grace period; this page describes the defaults.

## Defaults at a glance

| Setting | Default |
|---|---|
| Availability window | 7 days (rolling) |
| Earned credits | Permanent (never expire) |
| Disconnect grace | 5 minutes |
| Busy-network sharing | Proportional to contribution (availability score); unused shares redistributed |
| Credit valuation floor | 10 tokens/second |
| Credit valuation cap | 3× the network bar speed |
| Speed bar window | 30 days |
| Per-request time limit | 300 seconds |

## Related docs

- [How to add a worker](/docs/HOW-TO-ADD-A-WORKER.md)
- [How to set up a server](/docs/HOW-TO-SETUP-A-SERVER.md)
- [Set up a Strata node](/docs/STRATA-NODE-SETUP-GUIDE.md)
- [Agent onboarding guide](/docs/AGENT-ONBOARDING.md)