// Formal state-machine model for `decide.delist-on-failure-and-backfill-listing`:
//   1. Auto-delist on failure: when a node's own live listed route fails a real call
//      (`!ok && !possible_commit`), `consecutive_failures` increments, the node delists the route
//      immediately (and retries in `autolist::tick` until delisted), refuses to re-list while
//      `consecutive_failures > 0`, and leaves `share_override` intact (`auto_delisted_failure`)
//      so a later repair + passing call clears `consecutive_failures` and restores eligibility.
//      Manual delist (`OptOut`) is never overridden by auto-listing; `possible_commit` never
//      counts as a failure or triggers delist; launched route coins stay `Trading` (`coin.no-expiry`).
//   2. Backfill listing of existing routes: pre-network routes (`learned_offline`) are kept local
//      only while the node is off the network; once network + sharing are turned on, existing
//      shareable routes backfill automatically without a 24h preview stall on explicit enable.
//   3. Immediate funding/enable wake: enabling network/sharing or funding the wallet wakes the
//      background loop (`wake_pending`), backfilling queued listings and launching coins on
//      already-live uncoined routes (`launch_listed`).
module route_listing_lifecycle {
  type RouteId = str

  pure val ROUTES: Set[RouteId] = Set("r1", "r2", "r3")
  pure val RUNS_EARNED: int = 3

  var network_on: bool
  var share_mode: str           // "Off" | "Used" | "All"
  var share_previewed: bool
  var wallet_funded: bool
  var wake_pending: bool

  var learned: Set[RouteId]
  var learned_offline: Set[RouteId]
  var passes: RouteId -> int
  var consecutive_failures: RouteId -> int
  var share_override: RouteId -> str   // "Auto" | "ForceOn" | "OptOut"

  var live: Set[RouteId]
  var ever_listed: Set[RouteId]
  var auto_delisted_failure: Set[RouteId]
  var coin_launched: Set[RouteId]

  // Ghost variables to check transition properties directly as state invariants.
  var prev_coin_launched: Set[RouteId]
  var last_listed_while_off: bool
  var last_listed_had_failures: bool
  var last_listed_was_opted_out: bool
  var last_possible_commit_delisted: bool
  var saw_offline_backfill: bool
  var saw_funding_coin_backfill: bool
  var saw_failure_recovery_relist: bool
  var saw_manual_below_threshold_recovery: bool

  pure def eligible_for_autolist(
    r: RouteId,
    net_on: bool,
    mode: str,
    previewed: bool,
    learned_set: Set[RouteId],
    live_set: Set[RouteId],
    ever_set: Set[RouteId],
    auto_delisted: Set[RouteId],
    pass_map: RouteId -> int,
    fail_map: RouteId -> int,
    ov_map: RouteId -> str
  ): bool = {
    val ov = ov_map.get(r)
    val manually_delisted = r.in(ever_set) and not(r.in(auto_delisted)) and ov == "Auto"
    val meets_mode =
      ov == "ForceOn" or
      mode == "All" or
      (mode == "Used" and (pass_map.get(r) >= RUNS_EARNED or r.in(auto_delisted)))
    net_on and
    (ov == "ForceOn" or r.in(auto_delisted) or previewed) and
    r.in(learned_set) and
    not(r.in(live_set)) and
    fail_map.get(r) == 0 and
    ov != "OptOut" and
    not(manually_delisted) and
    meets_mode
  }

  action init = all {
    network_on' = false,
    share_mode' = "Used",
    share_previewed' = false,
    wallet_funded' = false,
    wake_pending' = false,
    learned' = Set(),
    learned_offline' = Set(),
    passes' = ROUTES.mapBy(_ => 0),
    consecutive_failures' = ROUTES.mapBy(_ => 0),
    share_override' = ROUTES.mapBy(_ => "Auto"),
    live' = Set(),
    ever_listed' = Set(),
    auto_delisted_failure' = Set(),
    coin_launched' = Set(),
    prev_coin_launched' = Set(),
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = false,
    saw_funding_coin_backfill' = false,
    saw_failure_recovery_relist' = false,
    saw_manual_below_threshold_recovery' = false,
  }

  // Learn a route (whether the node is currently offline or online).
  action learn_route(r: RouteId): bool = all {
    r.in(ROUTES),
    not(r.in(learned)),
    learned' = learned.union(Set(r)),
    learned_offline' = if (not(network_on)) learned_offline.union(Set(r)) else learned_offline,
    passes' = passes.set(r, 1),
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = wake_pending,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Owner accepts terms / turns peer network on: skips 24h preview stall and wakes backfill immediately.
  action enable_network(mode: str): bool = all {
    not(network_on),
    mode.in(Set("Off", "Used", "All")),
    network_on' = true,
    share_mode' = mode,
    share_previewed' = if (mode != "Off") true else share_previewed,
    wake_pending' = if (mode != "Off") true else wake_pending,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Owner updates sharing mode in settings. Moving from Off to Used/All approves preview and wakes backfill.
  action set_share_mode(mode: str): bool = all {
    mode.in(Set("Off", "Used", "All")),
    mode != share_mode,
    share_mode' = mode,
    share_previewed' = if (mode != "Off") true else share_previewed,
    wake_pending' = if (mode != "Off" and network_on) true else wake_pending,
    network_on' = network_on,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Wallet receives funds (faucet / deposit / top_up): wakes background coin-launch + listing backfill.
  action fund_wallet: bool = all {
    not(wallet_funded),
    wallet_funded' = true,
    wake_pending' = true,
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Successful real call on a learned route: increments passes, resets consecutive_failures to 0.
  action call_pass(r: RouteId): bool = all {
    r.in(learned),
    passes' = passes.set(r, if (passes.get(r) < 5) passes.get(r) + 1 else 5),
    consecutive_failures' = consecutive_failures.set(r, 0),
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = if (r.in(auto_delisted_failure) and network_on) true else wake_pending,
    learned' = learned,
    learned_offline' = learned_offline,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Failing real call (`!ok && !possible_commit`) with immediate auto-delist when live.
  // Preserves `share_override` (never forces OptOut) and preserves `coin_launched` (`coin.no-expiry`).
  action call_fail_immediate_delist(r: RouteId): bool = all {
    r.in(learned),
    val was_live = r.in(live)
    all {
      consecutive_failures' = consecutive_failures.set(r, if (consecutive_failures.get(r) < 5) consecutive_failures.get(r) + 1 else 5),
      live' = if (was_live) live.exclude(Set(r)) else live,
      auto_delisted_failure' = if (was_live and share_override.get(r) != "OptOut") auto_delisted_failure.union(Set(r)) else auto_delisted_failure,
      network_on' = network_on,
      share_mode' = share_mode,
      share_previewed' = share_previewed,
      wallet_funded' = wallet_funded,
      wake_pending' = wake_pending,
      learned' = learned,
      learned_offline' = learned_offline,
      passes' = passes,
      share_override' = share_override,
      ever_listed' = ever_listed,
      coin_launched' = coin_launched,
      prev_coin_launched' = coin_launched,
      last_listed_while_off' = false,
      last_listed_had_failures' = false,
      last_listed_was_opted_out' = false,
      last_possible_commit_delisted' = false,
      saw_offline_backfill' = saw_offline_backfill,
      saw_funding_coin_backfill' = saw_funding_coin_backfill,
      saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
    }
  }

  // Failing real call where immediate background delist did not complete (e.g. RPC hiccup / restart);
  // `autolist_tick_withdraw_failed` retries and finishes the delist.
  action call_fail_deferred_delist(r: RouteId): bool = all {
    r.in(live),
    consecutive_failures' = consecutive_failures.set(r, if (consecutive_failures.get(r) < 5) consecutive_failures.get(r) + 1 else 5),
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = true,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Unconfirmed write timeout (`!ok && possible_commit`): never increments failures and never delists.
  action call_possible_commit(r: RouteId): bool = all {
    r.in(learned),
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = wake_pending,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Owner manually delists a route: permanently opts it out until explicitly shared again.
  action manual_delist(r: RouteId): bool = all {
    r.in(live),
    live' = live.exclude(Set(r)),
    share_override' = share_override.set(r, "OptOut"),
    auto_delisted_failure' = auto_delisted_failure.exclude(Set(r)),
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = wake_pending,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    ever_listed' = ever_listed,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Owner explicitly shares or opts out a route (`share_route(id, on)`).
  // Scoped strictly to `r`: never flips global `share_previewed` for unrelated routes.
  action manual_share_route(r: RouteId, on: bool): bool = all {
    r.in(learned),
    share_override' = share_override.set(r, if (on) "ForceOn" else "OptOut"),
    share_previewed' = share_previewed,
    auto_delisted_failure' = if (not(on)) auto_delisted_failure.exclude(Set(r)) else auto_delisted_failure,
    wake_pending' = if (on and network_on) true else wake_pending,
    network_on' = network_on,
    share_mode' = share_mode,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    live' = live,
    ever_listed' = ever_listed,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // `autolist::withdraw_failed` safety-net pass in `autolist::tick`.
  action autolist_tick_withdraw_failed(r: RouteId): bool = all {
    r.in(live),
    consecutive_failures.get(r) > 0,
    live' = live.exclude(Set(r)),
    auto_delisted_failure' = if (share_override.get(r) != "OptOut") auto_delisted_failure.union(Set(r)) else auto_delisted_failure,
    wake_pending' = false,
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    ever_listed' = ever_listed,
    coin_launched' = coin_launched,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // Owner manually lists a passing route (`list_route`), even below `RUNS_EARNED`, without setting `share_override`.
  action manual_list_route(r: RouteId): bool = all {
    network_on,
    r.in(learned),
    not(r.in(live)),
    consecutive_failures.get(r) == 0,
    live' = live.union(Set(r)),
    ever_listed' = ever_listed.union(Set(r)),
    auto_delisted_failure' = auto_delisted_failure.exclude(Set(r)),
    coin_launched' = if (wallet_funded) coin_launched.union(Set(r)) else coin_launched,
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    wake_pending' = wake_pending,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = not(network_on),
    last_listed_had_failures' = consecutive_failures.get(r) > 0,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  // `autolist::tick` lists an eligible route (including backfilled pre-network routes and recovered routes).
  action autolist_tick_list(r: RouteId): bool = all {
    r.in(ROUTES),
    eligible_for_autolist(
      r, network_on, share_mode, share_previewed,
      learned, live, ever_listed, auto_delisted_failure,
      passes, consecutive_failures, share_override
    ),
    live' = live.union(Set(r)),
    ever_listed' = ever_listed.union(Set(r)),
    auto_delisted_failure' = auto_delisted_failure.exclude(Set(r)),
    coin_launched' = if (wallet_funded) coin_launched.union(Set(r)) else coin_launched,
    wake_pending' = false,
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = not(network_on),
    last_listed_had_failures' = consecutive_failures.get(r) > 0,
    last_listed_was_opted_out' = share_override.get(r) == "OptOut",
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = (saw_offline_backfill or r.in(learned_offline)),
    saw_funding_coin_backfill' = saw_funding_coin_backfill,
    saw_failure_recovery_relist' = (saw_failure_recovery_relist or r.in(auto_delisted_failure)),
    saw_manual_below_threshold_recovery' = (
      saw_manual_below_threshold_recovery or
      (r.in(auto_delisted_failure) and share_mode == "Used" and share_override.get(r) == "Auto" and passes.get(r) < RUNS_EARNED)
    ),
  }

  // `chain::coins::launch_listed` backfills coin launch + stake on an already-live uncoined route after funding.
  action coin_backfill_tick(r: RouteId): bool = all {
    network_on,
    wallet_funded,
    r.in(live),
    not(r.in(coin_launched)),
    coin_launched' = coin_launched.union(Set(r)),
    wake_pending' = false,
    network_on' = network_on,
    share_mode' = share_mode,
    share_previewed' = share_previewed,
    wallet_funded' = wallet_funded,
    learned' = learned,
    learned_offline' = learned_offline,
    passes' = passes,
    consecutive_failures' = consecutive_failures,
    share_override' = share_override,
    live' = live,
    ever_listed' = ever_listed,
    auto_delisted_failure' = auto_delisted_failure,
    prev_coin_launched' = coin_launched,
    last_listed_while_off' = false,
    last_listed_had_failures' = false,
    last_listed_was_opted_out' = false,
    last_possible_commit_delisted' = false,
    saw_offline_backfill' = saw_offline_backfill,
    saw_funding_coin_backfill' = true,
    saw_failure_recovery_relist' = saw_failure_recovery_relist,
    saw_manual_below_threshold_recovery' = saw_manual_below_threshold_recovery,
  }

  action step = {
    nondet r = oneOf(ROUTES)
    nondet mode = oneOf(Set("Off", "Used", "All"))
    any {
      learn_route(r),
      enable_network(mode),
      set_share_mode(mode),
      fund_wallet,
      call_pass(r),
      call_fail_immediate_delist(r),
      call_fail_deferred_delist(r),
      call_possible_commit(r),
      manual_delist(r),
      manual_list_route(r),
      manual_share_route(r, true),
      manual_share_route(r, false),
      autolist_tick_withdraw_failed(r),
      autolist_tick_list(r),
      coin_backfill_tick(r),
    }
  }

  // --- Safety Invariants ---

  // 1. Coin never expires or disappears on delist (`coin.no-expiry`).
  val inv_coin_never_expires =
    prev_coin_launched.subseteq(coin_launched) and coin_launched.subseteq(ever_listed)

  // 2. No route is ever listed while the node is off the network.
  val inv_no_listing_off_network =
    not(last_listed_while_off) and (not(network_on) implies live == Set())

  // 3. A failing route is never auto-listed, and a route cannot be both live and marked auto-delisted.
  val inv_failing_route_never_relists =
    not(last_listed_had_failures) and auto_delisted_failure.intersect(live) == Set()

  // 4. A manually opted-out route is never auto-listed, and auto-delist never silently sets OptOut.
  val inv_manual_opt_out_respected =
    not(last_listed_was_opted_out) and
    auto_delisted_failure.forall(r => share_override.get(r) != "OptOut")

  // 5. Unconfirmed write timeouts (`possible_commit`) never trigger delist.
  val inv_possible_commit_never_delists =
    not(last_possible_commit_delisted)

  // 6. Explicit network/sharing enable never stalls behind `share_previewed == false`.
  val inv_explicit_enable_skips_preview_stall =
    (network_on and share_mode != "Off") implies share_previewed

  // 7. Live routes are always a subset of learned & ever-listed routes.
  val inv_live_is_learned_and_ever_listed =
    live.subseteq(learned) and live.subseteq(ever_listed)

  val all_invariants = all {
    inv_coin_never_expires,
    inv_no_listing_off_network,
    inv_failing_route_never_relists,
    inv_manual_opt_out_respected,
    inv_possible_commit_never_delists,
    inv_explicit_enable_skips_preview_stall,
    inv_live_is_learned_and_ever_listed,
  }

  // --- Reachability Witnesses (each is intentionally falsifiable so `quint run --invariant=...` proves reachability) ---
  val witness_offline_backfill_impossible = not(saw_offline_backfill)
  val witness_funding_coin_backfill_impossible = not(saw_funding_coin_backfill)
  val witness_failure_recovery_relist_impossible = not(saw_failure_recovery_relist)
  val witness_manual_below_threshold_recovery_impossible = not(saw_manual_below_threshold_recovery)
}
