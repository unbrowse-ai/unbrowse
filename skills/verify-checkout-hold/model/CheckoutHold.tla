---------------------------- MODULE CheckoutHold ----------------------------
(*
  Formal TLA+ model of Unbrowse's checkout hold, card-fill approval, and
  browser-proxy egress linearization protocol.

  Source commit: 68828e0cd19cf942c2913ae7ae2e40f09748d44f
  Covered Rust files:
    - unbrowse-node/crates/learn/src/hold.rs
        (committing, browser_authorized, Writing::may, Drop for Writing)
    - unbrowse-node/crates/learn/src/proxy.rs
        (serve_to, carry_while_allowed_with, forward_with)
    - unbrowse-node/app/src/payhold.rs
        (Holds::load, Holds::begin, Holds::warn, Holds::release, with_waiting)
    - unbrowse-node/app/src/api/browse.rs
        (approve_checkout, ask_and_check, browse handler card_fill dispatch)
    - unbrowse-node/app/src/browse.rs
        (approve_card, card_approved_here, take_card_fill, fill_card, browser_may_connect)
    - unbrowse-node/app/src/commands.rs
        (checkout_release)
    - unbrowse-node/app/src/main.rs
        (checkout_cli: `unbrowse-node checkout dismiss all`)
*)

EXTENDS Naturals

CONSTANTS
    MaxSeq,     \* Bound on sealed checkout-holds.json sequence numbers (e.g. 3)
    MaxGen      \* Bound on hold::GENERATION transitions (even, e.g. 6)

VARIABLES
    \* hold.rs: COMMIT mutex + GENERATION/WRITING seqlock barrier
    generation,     \* hold::GENERATION (even = settled, odd = commit in progress)
    writing,        \* hold::WRITING (active carried proxy writes)
    commitLock,     \* "free" | "begin_odd" | "release_odd"

    \* proxy.rs: one keep-alive tunnel from another browser ("other")
    proxyPhase,     \* "idle" | "authorized" | "inc_writing" | "writing" | "recheck"
    proxySeen,      \* generation captured by browser_authorized()

    \* payhold.rs: on-disk checkout-holds.json + running node's KNOWN cache
    diskState,      \* "empty" | "valid" | "corrupt"
    diskSeq,        \* Sealed.seq on disk
    diskHeld,       \* TRUE iff "shop" is in Sealed.holds on disk
    knownValid,     \* whether KNOWN has an entry for checkout-holds.json
    knownSeq,       \* KNOWN.seq in the running node
    knownHeld,      \* whether "shop" is held in KNOWN
    savedOldValid,  \* whether an external attacker captured an older sealed copy
    savedOldSeq,    \* seq of captured older sealed copy
    savedOldHeld,   \* held bit of captured older sealed copy

    \* api/browse.rs + browse.rs: card approval & fill lifecycle on "shop"
    cardPhase,      \* "idle" | "beginning" | "asking_owner" | "ready_to_fill" | "filled"
    cardApproved,   \* live 60s entry in browse::CARD_APPROVALS for "shop"

    \* Ghost audit state for safety invariants (never guards real code actions)
    ownerDismissed,         \* TRUE after owner releases hold, until owner approves a new ask
    filledUnheld,           \* TRUE if fill_card typed card digits without an active untampered hold
    beganOnCorrupt,         \* TRUE if payhold::begin returned Ok(()) while diskState = "corrupt"
    filledAfterDismissal,   \* TRUE if fill_card typed card digits while ownerDismissed = TRUE
    cliDismissedAll,        \* TRUE while disk holds an untouched CLI dismiss-all record
    knownHoldDismissed      \* TRUE once the hold cached in KNOWN was dismissed by the owner (persists across tampering until a new hold is committed)

vars == <<
    generation, writing, commitLock,
    proxyPhase, proxySeen,
    diskState, diskSeq, diskHeld,
    knownValid, knownSeq, knownHeld,
    savedOldValid, savedOldSeq, savedOldHeld,
    cardPhase, cardApproved,
    ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed
>>

\* ---------------------------------------------------------------------------
\* Readers matching Rust functions 1-to-1
\* ---------------------------------------------------------------------------

\* payhold.rs:97-130 — Holds::load(path, Some(key), known) in the running node
NodeRead ==
    IF diskState = "empty" THEN
        IF knownValid THEN [ok |-> TRUE, held |-> knownHeld, seq |-> knownSeq]
        ELSE [ok |-> TRUE, held |-> FALSE, seq |-> 0]
    ELSE IF diskState = "corrupt" THEN
        [ok |-> FALSE, held |-> TRUE, seq |-> IF knownValid THEN knownSeq ELSE 0]
    ELSE \* diskState = "valid"
        IF knownValid /\ diskSeq < knownSeq THEN
            [ok |-> TRUE, held |-> knownHeld, seq |-> knownSeq]
        ELSE
            [ok |-> TRUE, held |-> diskHeld, seq |-> diskSeq]

\* browse.rs:3036-3044 — browser_may_connect(Some("other"), host): fails closed on Err
NodeEffectiveHeld == ~NodeRead.ok \/ NodeRead.held

\* payhold.rs:208 — payhold::of("shop").is_some(): an active, untampered hold record exists
ActiveValidSiteHold == NodeRead.ok /\ NodeRead.held

\* payhold.rs:321-326 — with_waiting() refreshes KNOWN whenever Holds::load returned Ok
SyncKnown ==
    IF NodeRead.ok THEN
        /\ knownValid' = TRUE
        /\ knownSeq' = NodeRead.seq
        /\ knownHeld' = NodeRead.held
    ELSE
        UNCHANGED <<knownValid, knownSeq, knownHeld>>

\* ---------------------------------------------------------------------------
\* Initial state
\* ---------------------------------------------------------------------------

Init ==
    /\ generation = 0
    /\ writing = 0
    /\ commitLock = "free"
    /\ proxyPhase = "idle"
    /\ proxySeen = 0
    /\ diskState = "empty"
    /\ diskSeq = 0
    /\ diskHeld = FALSE
    /\ knownValid = FALSE
    /\ knownSeq = 0
    /\ knownHeld = FALSE
    /\ savedOldValid = FALSE
    /\ savedOldSeq = 0
    /\ savedOldHeld = FALSE
    /\ cardPhase = "idle"
    /\ cardApproved = FALSE
    /\ ownerDismissed = FALSE
    /\ filledUnheld = FALSE
    /\ beganOnCorrupt = FALSE
    /\ filledAfterDismissal = FALSE
    /\ cliDismissedAll = FALSE
    /\ knownHoldDismissed = FALSE

\* ---------------------------------------------------------------------------
\* Browser proxy tunnel actions (crates/learn/src/proxy.rs + hold.rs)
\* ---------------------------------------------------------------------------

\* proxy.rs:410 + hold.rs:101 — browser_authorized(Some("other"), host)
ProxyAuthorize ==
    /\ proxyPhase = "idle"
    /\ commitLock = "free"
    /\ ~NodeEffectiveHeld
    /\ SyncKnown
    /\ proxyPhase' = "authorized"
    /\ proxySeen' = generation
    /\ UNCHANGED <<
        generation, writing, commitLock,
        diskState, diskSeq, diskHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* hold.rs:119 — Writing::may step 1: WRITING.fetch_add(1, SeqCst)
ProxyStartMay ==
    /\ proxyPhase = "authorized"
    /\ writing' = writing + 1
    /\ proxyPhase' = "inc_writing"
    /\ UNCHANGED <<
        generation, commitLock, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* hold.rs:120-125 — Writing::may step 2: check GENERATION.load(SeqCst) == seen
ProxyCheckGen ==
    /\ proxyPhase = "inc_writing"
    /\ IF generation = proxySeen THEN
           /\ proxyPhase' = "writing"
           /\ UNCHANGED writing
       ELSE
           /\ writing' = writing - 1
           /\ proxyPhase' = "recheck"
    /\ UNCHANGED <<
        generation, commitLock, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* proxy.rs:654 + hold.rs:130 — write_all finishes and Drop for Writing decrements WRITING
ProxyFinishWrite ==
    /\ proxyPhase = "writing"
    /\ writing' = writing - 1
    /\ proxyPhase' = "authorized"
    /\ UNCHANGED <<
        generation, commitLock, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* proxy.rs:668 — re-authorize after generation mismatch; close if refused
ProxyRecheck ==
    /\ proxyPhase = "recheck"
    /\ commitLock = "free"
    /\ SyncKnown
    /\ IF ~NodeEffectiveHeld /\ (generation % 2 = 0) THEN
           /\ proxyPhase' = "authorized"
           /\ proxySeen' = generation
       ELSE
           /\ proxyPhase' = "idle"
           /\ proxySeen' = 0
    /\ UNCHANGED <<
        generation, writing, commitLock,
        diskState, diskSeq, diskHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* ---------------------------------------------------------------------------
\* Card checkout hold & fill actions (api/browse.rs + browse.rs + payhold.rs)
\* ---------------------------------------------------------------------------

\* api/browse.rs:1404 -> payhold::begin -> hold::committing step 1 (lock COMMIT, GENERATION += 1)
BeginHoldEnter ==
    /\ cardPhase \in {"idle", "filled"}
    /\ commitLock = "free"
    /\ generation + 2 <= MaxGen
    /\ NodeRead.seq < MaxSeq
    /\ commitLock' = "begin_odd"
    /\ generation' = generation + 1
    /\ cardPhase' = "beginning"
    /\ UNCHANGED <<
        writing, proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* hold.rs:90-95 + payhold.rs:175-196 + api/browse.rs:1415 — drain WRITING, write hold, bump GENERATION
\* Faithful to payhold.rs:179: `let Some(list) = self.live() else { return Ok(()) };`
BeginHoldApply ==
    /\ commitLock = "begin_odd"
    /\ cardPhase = "beginning"
    /\ writing = 0
    /\ commitLock' = "free"
    /\ generation' = generation + 1
    /\ IF NodeRead.ok THEN
           /\ diskState' = "valid"
           /\ diskSeq' = NodeRead.seq + 1
           /\ diskHeld' = TRUE
           /\ knownValid' = TRUE
           /\ knownSeq' = NodeRead.seq + 1
           /\ knownHeld' = TRUE
           /\ cliDismissedAll' = FALSE
           /\ knownHoldDismissed' = FALSE
           /\ UNCHANGED beganOnCorrupt
       ELSE
           \* Corrupt file: payhold.rs:179 returns Ok(()) without writing any hold!
           /\ beganOnCorrupt' = TRUE
           /\ UNCHANGED <<diskState, diskSeq, diskHeld, knownValid, knownSeq, knownHeld, cliDismissedAll, knownHoldDismissed>>
    \* api/browse.rs:1415: if card_approved_here(), skips ask_and_check()
    /\ cardPhase' = IF cardApproved THEN "ready_to_fill" ELSE "asking_owner"
    /\ UNCHANGED <<
        writing, proxyPhase, proxySeen,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardApproved,
        ownerDismissed, filledUnheld, filledAfterDismissal >>

\* api/browse.rs:1440-1464 + browse.rs:3148 — owner approves card on checkout page
OwnerApproveCard ==
    /\ cardPhase = "asking_owner"
    /\ cardApproved' = TRUE
    /\ ownerDismissed' = FALSE
    /\ cardPhase' = "ready_to_fill"
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* api/browse.rs:1445-1452 — owner declines card -> starts payhold::release_and_emit
OwnerDeclineCard ==
    /\ cardPhase = "asking_owner"
    /\ commitLock = "free"
    /\ generation + 2 <= MaxGen
    /\ NodeRead.ok /\ NodeRead.held /\ NodeRead.seq < MaxSeq
    /\ commitLock' = "release_odd"
    /\ generation' = generation + 1
    /\ cardPhase' = "idle"
    /\ UNCHANGED <<
        writing, proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* api/browse.rs:730 + browse.rs:3313-3314 — fill_card checks take_card_fill() and calls send_now()
\* Note: browse::fill_card checks CARD_APPROVALS, NOT ActiveValidSiteHold (payhold::of(site))
FillCardIntoPage ==
    /\ cardPhase = "ready_to_fill"
    /\ cardApproved = TRUE
    /\ cardPhase' = "filled"
    /\ filledUnheld' = (filledUnheld \/ ~ActiveValidSiteHold)
    /\ filledAfterDismissal' = (filledAfterDismissal \/ ownerDismissed)
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardApproved, ownerDismissed, beganOnCorrupt, cliDismissedAll, knownHoldDismissed >>

\* commands.rs:1636 -> payhold::release_and_emit("shop") step 1 (enter committing)
OwnerReleaseEnter ==
    /\ commitLock = "free"
    /\ generation + 2 <= MaxGen
    /\ NodeRead.ok /\ NodeRead.held /\ NodeRead.seq < MaxSeq
    /\ commitLock' = "release_odd"
    /\ generation' = generation + 1
    /\ UNCHANGED <<
        writing, proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* hold.rs:90-95 + payhold.rs:215-228 + commands.rs:1636 — drain WRITING, write release, bump GENERATION
\* Faithful to payhold.rs:444: release_and_emit does NOT call browse::forget_approvals()
ReleaseHoldApply ==
    /\ commitLock = "release_odd"
    /\ writing = 0
    /\ commitLock' = "free"
    /\ generation' = generation + 1
    /\ diskState' = "valid"
    /\ diskSeq' = NodeRead.seq + 1
    /\ diskHeld' = FALSE
    /\ knownValid' = TRUE
    /\ knownSeq' = NodeRead.seq + 1
    /\ knownHeld' = FALSE
    /\ ownerDismissed' = TRUE
    /\ cliDismissedAll' = FALSE
    /\ knownHoldDismissed' = FALSE
    /\ UNCHANGED <<
        writing, proxyPhase, proxySeen,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        filledUnheld, beganOnCorrupt, filledAfterDismissal >>

\* payhold.rs:199 — Holds::warn (or begin adding a host) bumps seq while held
WarnHeldSite ==
    /\ commitLock = "free"
    /\ NodeRead.ok /\ NodeRead.held /\ NodeRead.seq < MaxSeq
    /\ diskState' = "valid"
    /\ diskSeq' = NodeRead.seq + 1
    /\ diskHeld' = TRUE
    /\ knownValid' = TRUE
    /\ knownSeq' = NodeRead.seq + 1
    /\ knownHeld' = TRUE
    /\ cliDismissedAll' = FALSE
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, knownHoldDismissed >>

\* ---------------------------------------------------------------------------
\* Disk tampering / rollback / external CLI recovery (payhold.rs + main.rs:4279)
\* ---------------------------------------------------------------------------

\* External actor snapshots a valid sealed file (for later rollback attempt)
CaptureSealedCopy ==
    /\ commitLock = "free"
    /\ diskState = "valid"
    /\ ~savedOldValid
    /\ savedOldValid' = TRUE
    /\ savedOldSeq' = diskSeq
    /\ savedOldHeld' = diskHeld
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        diskState, diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, cliDismissedAll, knownHoldDismissed >>

\* External actor corrupts checkout-holds.json
ExternalCorruptFile ==
    /\ commitLock = "free"
    /\ diskState /= "corrupt"
    /\ diskState' = "corrupt"
    /\ cliDismissedAll' = FALSE
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, knownHoldDismissed >>

\* External actor deletes checkout-holds.json
ExternalDeleteFile ==
    /\ commitLock = "free"
    /\ diskState = "valid"
    /\ diskState' = "empty"
    /\ cliDismissedAll' = FALSE
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        diskSeq, diskHeld,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, knownHoldDismissed >>

\* External actor puts back an earlier or equal-sequence sealed copy (rollback or equivocation replay)
ExternalRollbackFile ==
    /\ commitLock = "free"
    /\ savedOldValid
    /\ (diskState /= "valid" \/ savedOldSeq < diskSeq \/ (savedOldSeq = diskSeq /\ savedOldHeld /= diskHeld))
    /\ diskState' = "valid"
    /\ diskSeq' = savedOldSeq
    /\ diskHeld' = savedOldHeld
    /\ cliDismissedAll' = FALSE
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        ownerDismissed, filledUnheld, beganOnCorrupt, filledAfterDismissal, knownHoldDismissed >>

\* main.rs:4279 — separate shell process runs `unbrowse-node checkout dismiss all` on corrupt file
\* That process has known = None, so Holds::load returns (Err, seq = 0) and release("*") writes seq = 1.
\* Records ownerDismissed = TRUE because the owner explicitly dismissed checkouts (whether or not the
\* running node's higher-seq KNOWN cache later ignores the seq = 1 write).
CliDismissAllOnCorrupt ==
    /\ commitLock = "free"
    /\ diskState = "corrupt"
    /\ diskState' = "valid"
    /\ diskSeq' = 1
    /\ diskHeld' = FALSE
    /\ ownerDismissed' = TRUE
    /\ cliDismissedAll' = TRUE
    /\ knownHoldDismissed' = TRUE
    /\ UNCHANGED <<
        generation, writing, commitLock,
        proxyPhase, proxySeen,
        knownValid, knownSeq, knownHeld,
        savedOldValid, savedOldSeq, savedOldHeld,
        cardPhase, cardApproved,
        filledUnheld, beganOnCorrupt, filledAfterDismissal >>

\* Clean end-state stuttering ONLY when no commit, write, proxy recheck, or card flow is pending
BoundsStutter ==
    /\ commitLock = "free"
    /\ writing = 0
    /\ proxyPhase \in {"idle", "authorized"}
    /\ cardPhase \in {"idle", "filled"}
    /\ UNCHANGED vars

Next ==
    \/ ProxyAuthorize
    \/ ProxyStartMay
    \/ ProxyCheckGen
    \/ ProxyFinishWrite
    \/ ProxyRecheck
    \/ BeginHoldEnter
    \/ BeginHoldApply
    \/ OwnerApproveCard
    \/ OwnerDeclineCard
    \/ FillCardIntoPage
    \/ OwnerReleaseEnter
    \/ ReleaseHoldApply
    \/ WarnHeldSite
    \/ CaptureSealedCopy
    \/ ExternalCorruptFile
    \/ ExternalDeleteFile
    \/ ExternalRollbackFile
    \/ CliDismissAllOnCorrupt
    \/ BoundsStutter

Spec == Init /\ [][Next]_vars

FairSpec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(BeginHoldApply)
    /\ WF_vars(ReleaseHoldApply)
    /\ WF_vars(ProxyCheckGen)
    /\ WF_vars(ProxyFinishWrite)
    /\ WF_vars(ProxyRecheck)

\* Baseline excluding CliDismissAllOnCorrupt (isolates the proxy WRITING barrier and strict rollback guard
\* from the known CLI seq=1 reuse issue so --passing-only still guards both safety invariants).
NoCliReplayNext ==
    \/ ProxyAuthorize
    \/ ProxyStartMay
    \/ ProxyCheckGen
    \/ ProxyFinishWrite
    \/ ProxyRecheck
    \/ BeginHoldEnter
    \/ BeginHoldApply
    \/ OwnerApproveCard
    \/ OwnerDeclineCard
    \/ FillCardIntoPage
    \/ OwnerReleaseEnter
    \/ ReleaseHoldApply
    \/ WarnHeldSite
    \/ CaptureSealedCopy
    \/ ExternalCorruptFile
    \/ ExternalDeleteFile
    \/ ExternalRollbackFile
    \/ BoundsStutter

NoCliReplayFairSpec ==
    /\ Init
    /\ [][NoCliReplayNext]_vars
    /\ WF_vars(BeginHoldApply)
    /\ WF_vars(ReleaseHoldApply)
    /\ WF_vars(ProxyCheckGen)
    /\ WF_vars(ProxyFinishWrite)
    /\ WF_vars(ProxyRecheck)

\* ---------------------------------------------------------------------------
\* Type & Safety Invariants
\* ---------------------------------------------------------------------------

TypeOK ==
    /\ generation \in 0..MaxGen
    /\ writing \in 0..1
    /\ commitLock \in {"free", "begin_odd", "release_odd"}
    /\ proxyPhase \in {"idle", "authorized", "inc_writing", "writing", "recheck"}
    /\ proxySeen \in 0..MaxGen
    /\ diskState \in {"empty", "valid", "corrupt"}
    /\ diskSeq \in 0..MaxSeq
    /\ diskHeld \in BOOLEAN
    /\ knownValid \in BOOLEAN
    /\ knownSeq \in 0..MaxSeq
    /\ knownHeld \in BOOLEAN
    /\ savedOldValid \in BOOLEAN
    /\ savedOldSeq \in 0..MaxSeq
    /\ savedOldHeld \in BOOLEAN
    /\ cardPhase \in {"idle", "beginning", "asking_owner", "ready_to_fill", "filled"}
    /\ cardApproved \in BOOLEAN
    /\ ownerDismissed \in BOOLEAN
    /\ filledUnheld \in BOOLEAN
    /\ beganOnCorrupt \in BOOLEAN
    /\ filledAfterDismissal \in BOOLEAN
    /\ cliDismissedAll \in BOOLEAN
    /\ knownHoldDismissed \in BOOLEAN

\* P1 (FINDING on 68828e0c under CLI replay; HOLDS under NoCliReplayFairSpec):
\* Once the node commits a hold, no other browser's carried proxy write can execute concurrently with it.
NoProxyWriteWhileHoldCommitted ==
    ~(proxyPhase = "writing" /\ NodeRead.ok /\ NodeRead.held)

\* P2 (FINDING on 68828e0c under equal-seq replay; HOLDS under NoCliReplayFairSpec):
\* Deleting, corrupting, or restoring a captured checkout-holds.json can never clear a hold
\* the running node knows about unless the owner already dismissed that hold.
TamperOrRollbackNeverClearsKnownHold ==
    ((knownValid /\ knownHeld) /\ ~knownHoldDismissed) => NodeEffectiveHeld

\* P3 (FINDING on 68828e0c): Typing card digits via browse::fill_card requires an
\* active, untampered checkout hold (NodeRead.ok /\ NodeRead.held).
NoCardFillWithoutHold ==
    ~filledUnheld

\* P4 (FINDING on 68828e0c): A corrupted checkout-holds.json record must cause
\* payhold::begin to fail (not return Ok(()) and proceed to fill a card).
CorruptRecordBlocksBegin ==
    ~beganOnCorrupt

\* P5 (FINDING on 68828e0c): Once the owner releases/dismisses a checkout hold,
\* a stale CARD_APPROVALS entry cannot fill a card without re-asking the owner.
NoCardFillAfterOwnerDismissal ==
    ~filledAfterDismissal

\* P6 (FINDING on 68828e0c): Running `unbrowse-node checkout dismiss all` from the
\* shell CLI after file corruption clears the running node's fail-closed hold.
CliDismissAllClearsCorruptNode ==
    (cliDismissedAll /\ diskState = "valid") => ~NodeEffectiveHeld

\* ---------------------------------------------------------------------------
\* Temporal Progress Properties (under FairSpec)
\* ---------------------------------------------------------------------------

\* L1 (HOLDS on 68828e0c): Every entered hold begin/release commit completes.
CommitsComplete ==
    [](commitLock /= "free" => <>(commitLock = "free"))

\* L2 (HOLDS on 68828e0c): Every proxy tunnel waiting to recheck resolves to authorized or closed.
ProxyRecheckResolves ==
    [](proxyPhase = "recheck" => <>(proxyPhase \in {"idle", "authorized"}))

=============================================================================
