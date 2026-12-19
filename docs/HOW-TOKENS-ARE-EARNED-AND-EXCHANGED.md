# How Tokens Are Earned and Exchanged

A plain-language guide for OpenMyToken members. No engineering background needed.

## The one-minute version

OpenMyToken is an open network for sharing AI compute. As a member you can use:

- **Your own machines, always.** A node you connect is yours to use freely. No credits, no limits, no gate.
- **Other people's machines, when the network has room.** Any member in good standing can use spare network capacity.
- **Other people's machines, when the network is busy.** Then access is shared out fairly, based on two rolling measurements described below.

Two things are measured for every member. **Both look back over a rolling 7-day window.**

1. **Availability score** — how reliably your machines have been ready to serve lately.
2. **Exchange balance** — the work your machines supplied to the network, minus the work the network supplied to you.

They are related but never mixed: **availability never turns into spendable credits**, and exchange credits never boost your availability share.

## How much can you use, and when?

### When the network is idle

Plenty of spare capacity and little demand: **you can use all of the unused spare capacity.** If you are the only person requesting, you get everything that is free — even if your exchange balance is negative.

### When the network is busy

If there is a queue, or every slot is filled, capacity is split into two pools, **50/50 by default**:

- **The availability pool** goes to members by availability score. Your share is proportional to your score; if nobody has a score yet, everyone gets an equal share. Every member keeps at least one slot.
- **The credit pool** is divided equally among members with a positive exchange balance. Each request reserves what it is likely to spend, so two requests can never spend the same balance.
- **Nothing sits idle.** If one pool has no users, its capacity is lent to the other.

Members with **legacy credits** (from the old system) hold a separate, uncapped entitlement. Those credits still work and are never converted into anything else.

Shares are recomputed at request boundaries: a running job is never cancelled to make room for a newcomer. The worst-case wait for a newcomer is bounded by the per-request time limit (300 seconds).

## The two measurements

### Availability score — "how reliable have you been lately?"

Every moment your node is **connected, not paused, and not suspended** adds to your score:

```text
availability score = verified speed × time ready   (over the last 7 days)
```

- Speed means the throughput your machine was actually verified to run at during that stretch.
- **Offline time earns nothing.** Paused time — capacity you reserved for your own private use — earns nothing. Suspended time earns nothing.
- A short disconnect does not wipe your standing: you still count as online for **5 minutes** after your node's last active moment.
- A new speed measurement never rewrites older stretches — each moment is scored at the speed it actually ran at.

**What it earns you:** your share of the availability pool when the network is busy, and the right to draw on network capacity at all (see "Your first day" below). **What it never becomes:** spendable credits.

### Exchange balance — "what have you given, and what have you taken?"

Every completed job writes a matched pair of entries:

- The **provider** — the member whose machine served the job — gets **+credits**.
- The **requester** — the member who sent the request — gets **−credits**.

Your balance is the sum of everything from the last 7 days: **supplied − consumed**. It can go negative. A negative balance is **not a debt**: it is never collected, it does not block your use of spare capacity, and it does not reduce your availability share. It simply means you have taken more than you gave lately.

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
- **Your availability score starts accruing right after verification.** The first verified moment counts from the start — there is no 7-day history requirement and no minimum.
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

Two catches:

- **Credits do not roll over permanently.** Both sides of every exchange — the + and the − — expire when they leave the 7-day window. Your balance today is everything from the last 7 days. Use what you earn while it is fresh.
- **Consumption counts against you.** Supply 10,000 and consume 4,000 in the window, and your balance is +6,000.

What keeps rolling is your **availability**: as long as your node stays verified and ready, your score keeps accruing. But it too only looks back 7 days, so a long pause lowers it. Neither measurement is a permanent bank — the design keeps everyone working in the present.

## Where to see your own numbers

Your dashboard's **My stats → Contribution & exchange** card shows your live availability score, online status, exchange balance (with 7-day supplied/consumed breakdown), reserved amounts, and legacy spendable balance. Admins also get a network-wide capacity panel and a contribution table.

## FAQ / edge cases

**My balance is negative. Am I in debt?**
No. Negative just means you consumed more than you supplied in the last 7 days. Nothing is collected, spare-capacity use is not blocked, and your availability share is untouched.

**My node dropped offline for a minute. Did I lose my standing?**
You still count as online for 5 minutes after your node's last active moment. Reconnect and counting resumes.

**I paused my machine because I wanted to use it myself.**
Paused time earns nothing — capacity reserved for private use does not count. Bring it back online and earning resumes.

**Can I take my machine back while it is serving someone?**
The owner can reclaim their own node, but only when no other slot in the network can back the running job. The rest of the network is always tried first.

**How are newcomers treated when everyone is busy?**
New requesters get equal weight in the availability pool when nobody has scores yet, and at least one slot in each pool they qualify for. Shares recompute at request boundaries; running jobs are never cancelled for a newcomer, and the worst-case wait is bounded by the 300-second per-request limit.

**Is anyone automatically blocked for gaming the system?**
Nothing is auto-blocked. An abuse monitor only *flags* patterns — reciprocal traffic rings between accounts, disposable accounts, replayed completion records — for human review.

**Can I farm credits by having accounts exchange work with each other?**
Self-service (your machine serving your own requests) earns nothing, and reciprocal patterns get flagged. Either way there is no permanent bank: everything expires after 7 days.

**Do old purchased or earned credits still work?**
Yes. Legacy credits are a separate, permanent entitlement. They are still honored at the gate and in scheduling, and they are never converted into exchange credits.

**Are these numbers fixed?**
The defaults are: 7-day windows for both measurements, a 50/50 busy-network split, a 5-minute disconnect grace, and a 300-second per-request limit. Admins can tune the window lengths and the split; this page describes the defaults.

## Defaults at a glance

| Setting | Default |
|---|---|
| Availability window | 7 days (rolling) |
| Exchange window | 7 days (rolling) |
| Disconnect grace | 5 minutes |
| Busy-network split | 50% availability / 50% credits |
| Credit valuation floor | 10 tokens/second |
| Credit valuation cap | 3× the network bar speed |
| Speed bar window | 30 days |
| Per-request time limit | 300 seconds |

## Related docs

- [How to add a worker](/docs/HOW-TO-ADD-A-WORKER.md)
- [How to set up a server](/docs/HOW-TO-SETUP-A-SERVER.md)
- [Set up a Strata node](/docs/STRATA-NODE-SETUP-GUIDE.md)
- [Agent onboarding guide](/docs/AGENT-ONBOARDING.md)