---
name: verify-checkout-hold
description: "Formally model-check Unbrowse's checkout hold, card-fill approval, and browser-proxy egress barrier (payhold, crates/learn hold/proxy, browse card fill, checkout_release) with TLA+ and TLC. Use before changing checkout holds, card approvals, proxy write gating, or sealed hold persistence."
---

# verify-checkout-hold

Formally verifies the concurrency and persistence promises behind Unbrowse's card-checkout hold: once the owner is asked about paying with a card on a site, no other browser's carried proxy write can slip past a committed hold, disk tampering or rollback cannot clear a known hold, and card digits should only be typed while an untampered, undismissed hold is active.

- **Tool:** TLA+ with TLC (`tla2tools.jar` `2026.12.24.201134`, Java 11+). Chosen because the risk lives in interleavings across async proxy writes, `COMMIT`/`GENERATION`/`WRITING` atomics, owner releases, and cross-process disk updates that unit tests rarely reach.
- **Model files:** [model/CheckoutHold.tla](model/CheckoutHold.tla), [model/CheckoutHold.cfg](model/CheckoutHold.cfg), [model/CheckoutHold.passing.cfg](model/CheckoutHold.passing.cfg), [model/CheckoutHold.barrier.cfg](model/CheckoutHold.barrier.cfg), [model/CheckoutHold.view.mjs](model/CheckoutHold.view.mjs).
- **Runner:** `scripts/verify-checkout-hold`.

## Coverage and sync commit

- **Last verified in sync at commit:** `68828e0cd19cf942c2913ae7ae2e40f09748d44f`

Check whether your branch touches any covered file before editing or before opening a PR:

```sh
git diff --name-only 68828e0cd19cf942c2913ae7ae2e40f09748d44f..HEAD -- \
  unbrowse-node/crates/learn/src/hold.rs \
  unbrowse-node/crates/learn/src/proxy.rs \
  unbrowse-node/app/src/payhold.rs \
  unbrowse-node/app/src/api/browse.rs \
  unbrowse-node/app/src/browse.rs \
  unbrowse-node/app/src/commands.rs \
  unbrowse-node/app/src/main.rs
```

| Covered file | Functions modeled | Model actions / operators |
|---|---|---|
| `unbrowse-node/crates/learn/src/hold.rs` | `committing`, `browser_authorized`, `Writing::may`, `Drop for Writing` | `BeginHoldEnter`, `BeginHoldApply`, `OwnerReleaseEnter`, `ReleaseHoldApply`, `ProxyAuthorize`, `ProxyStartMay`, `ProxyCheckGen`, `ProxyFinishWrite` |
| `unbrowse-node/crates/learn/src/proxy.rs` | `serve_to`, `carry_while_allowed_with`, `forward_with` | `ProxyAuthorize`, `ProxyStartMay`, `ProxyCheckGen`, `ProxyFinishWrite`, `ProxyRecheck` |
| `unbrowse-node/app/src/payhold.rs` | `Holds::load`, `Holds::begin`, `Holds::warn`, `Holds::release`, `with_waiting`, `release_and_emit` | `NodeRead`, `SyncKnown`, `BeginHoldApply`, `ReleaseHoldApply`, `WarnHeldSite`, `ExternalCorruptFile`, `ExternalDeleteFile`, `ExternalRollbackFile` |
| `unbrowse-node/app/src/api/browse.rs` | `approve_checkout`, `ask_and_check`, `card_fill` dispatch | `BeginHoldEnter`, `BeginHoldApply`, `OwnerApproveCard`, `OwnerDeclineCard`, `FillCardIntoPage` |
| `unbrowse-node/app/src/browse.rs` | `approve_card`, `card_approved_here`, `take_card_fill`, `fill_card`, `browser_may_connect` | `NodeEffectiveHeld`, `OwnerApproveCard`, `FillCardIntoPage` |
| `unbrowse-node/app/src/commands.rs` | `checkout_release` | `OwnerReleaseEnter`, `ReleaseHoldApply` |
| `unbrowse-node/app/src/main.rs` | `checkout_cli` (`unbrowse-node checkout dismiss all`) | `CliDismissAllOnCorrupt` |

## Properties checked

| Invariant / Property | Plain-English promise | Harm if broken | Status at `68828e0c` |
|---|---|---|---|
| `NoDeadlock` / `CommitsComplete` / `ProxyRecheckResolves` | Neither the commit barrier (`GENERATION`/`WRITING`) nor proxy re-authorization can wedge permanently (checked under `FairSpec` weak fairness). | All browser egress or checkout releases hang until the node restarts. | **Holds** (exhaustive) |
| `NoProxyWriteWhileHoldCommitted` | Once a checkout hold is committed, no other browser's carried proxy write executes concurrently with that hold. | An agent's background tab or worker submits or mutates a checkout over a keep-alive tunnel; holds under the `WRITING` barrier alone, but fails when CLI `seq = 1` reuse allows an equal-sequence held file replay during an active proxy write. | **Open finding** (equal-seq replay trace) |
| `TamperOrRollbackNeverClearsKnownHold` | Deleting, corrupting, or restoring a captured sealed `checkout-holds.json` cannot clear a hold the running node knows about. | CLI `dismiss all` reuses `seq = 1` on a corrupted file, and `payhold.rs:125` only rejects `r.seq < k.0`, so restoring an equal-sequence unheld copy clears a known hold. | **Open finding** (equal-seq replay trace) |
| `CorruptRecordBlocksBegin` | When `checkout-holds.json` is unreadable or tampered, `payhold::begin` refuses so no card is filled. | Card approval and fill proceed without a persisted hold record for the site (`payhold.rs:179` returns `Ok(())` when `self.live()` is `None`). | **Open finding** (3-step trace) |
| `CliDismissAllClearsCorruptNode` | Running `unbrowse-node checkout dismiss all` from a shell CLI after file corruption clears the running node's fail-closed hold. | Running node with `KNOWN.seq >= 2` rejects the CLI's fresh `seq = 1` file as a rollback (`payhold.rs:125`) and stays wedged held until restart. | **Open finding** (5-step trace) |
| `NoCardFillWithoutHold` | `browse::fill_card` only types card digits into a page while an active, untampered checkout hold (`NodeRead.ok /\ NodeRead.held`) exists. | Either the owner dismisses the hold between `approve_checkout` and `fill_card`, or the hold file is corrupted; `fill_card` checks `CARD_APPROVALS` without checking `payhold::of(site)` and types the card anyway. | **Open finding** (5-step corrupt / 6-step release trace) |
| `NoCardFillAfterOwnerDismissal` | Releasing or dismissing a hold revokes pre-dismissal `CARD_APPROVALS` entries so another fill must ask the owner again. | A second card field fill within 60s silently re-opens a dismissed hold and fills the card without asking (`release_and_emit` never calls `forget_approvals`, and CLI dismissal leaves `CARD_APPROVALS` intact). | **Open finding** (6-step trace) |

## Run

Run from the repository root. Every run executes TLC inside a temporary directory and cleans it up on exit.

```sh
# 1. Check the passing core safety & liveness properties (exits 0 when all hold):
skills/verify-checkout-hold/scripts/verify-checkout-hold --passing-only

# 2. Check core passing properties plus each open finding independently:
skills/verify-checkout-hold/scripts/verify-checkout-hold --all

# 3. Verify the checker still catches seeded breaks of safety and liveness:
skills/verify-checkout-hold/scripts/verify-checkout-hold --self-test
```

Read every TLA+ result with the pstack `/statechart` skill on [model/CheckoutHold.tla](model/CheckoutHold.tla), using [model/CheckoutHold.cfg](model/CheckoutHold.cfg) and [model/CheckoutHold.view.mjs](model/CheckoutHold.view.mjs) for plain-English shortest counterexample paths and state diagrams.

## Scope, bounds, and assumptions

- **Bounds:** `MaxSeq = 3` (up to 3 sealed file sequence bumps), `MaxGen = 6` (up to 3 commit barriers), 1 checkout site (`"shop"`), 1 external browser keep-alive tunnel (`"other"`), 1 card-fill flow, 1 owner, 1 external shell CLI process, and 1 disk tamperer.
- **Assumptions:** Rust `Ordering::SeqCst` operations on `GENERATION` and `WRITING` are modeled as sequentially consistent atomic steps; `hold::COMMIT`, `payhold::ONE`, and `hold_money_file` provide mutual exclusion; `to.write_all` finishes within `WRITE_WAIT` (10s) and drops `Writing`.
- **Not covered:** Multi-site simultaneous holds (`MOST_HOSTS` truncation past 8 hosts), `hold::VISITS` interaction with `mint.rs` signing visits, `PENDING_SNAPSHOT` lock ordering with `hands`/`owner_dialog`, SSE event ordering in `api/window.rs`, and cryptographic strength of `owner_pass::seal_text_with`.

## Interpreting results and updating the model

1. **Real bug vs. modeling error:** Open every Rust function named in the counterexample's actions and trace the steps line by line. If the real Rust code permits every step in that sequence, it is a real bug: report the shortest path in the code's words and do not weaken the invariant. If a step is impossible in the real code (for example, a lock or guard the model omitted), fix the model so each atomic action matches the real Rust boundary, then rerun.
2. **Updating after intended code changes:** First update [model/CheckoutHold.tla](model/CheckoutHold.tla) so every modified Rust function still maps 1-to-1 to its model action. If your change fixes one of the open findings above, move that invariant into [model/CheckoutHold.passing.cfg](model/CheckoutHold.passing.cfg), confirm `--passing-only` exits 0 and `--self-test` still passes, and update the status table above.
3. **Moving the sync commit:** Update the `Last verified in sync at commit` SHA above **only after** you have verified that [model/CheckoutHold.tla](model/CheckoutHold.tla) accurately reflects every covered file at the new commit and rerun both `--passing-only` and `--all`.
