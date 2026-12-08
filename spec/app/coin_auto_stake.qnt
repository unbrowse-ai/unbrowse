// Formal state-machine model for `decide.list-launch-and-use-to-own`
// (`coin.dev-buy` + `coin.use-to-own`):
//   1. Listing posts a root, shows on chain (`Listings.show`), swaps missing USDC->UNB
//      for 1% of spendable wallet balance (above gas reserve, above dust floor),
//      launches the route coin, and stakes it.
//   2. Calling another node's network route records that content was read; only after
//      `unbrowse_judge(verdict: "right")` does the node feedback-stake 1% of spendable
//      balance, at most once per route (skipped if already staked in that coin).
module coin_auto_stake {
  type RouteId = str

  pure val ROUTES: Set[RouteId] = Set("own_1", "own_2", "net_1", "net_2")
  pure val OWN_ROUTES: Set[RouteId] = Set("own_1", "own_2")
  pure val NET_ROUTES: Set[RouteId] = Set("net_1", "net_2")

  // Denominated in USDC cents (100 = $1.00) and UNB whole units (1:10 price for model).
  pure val GAS_RESERVE: int = 25      // $0.25 USDC kept for Arc gas
  pure val MIN_SWAP_USDC: int = 5     // $0.05 USDC dust floor
  pure val UNB_PER_CENT: int = 10     // 10 UNB per $0.01 USDC
  pure val BPS: int = 100             // 1% default share

  var wallet_usdc: int
  var initial_usdc: int
  var held_unb: int
  var allowance: int
  var last_swap_usdc: int

  var listed: Set[RouteId]
  var credited: Set[RouteId]
  var launched: Set[RouteId]
  var called: Set[RouteId]
  var judged_right: Set[RouteId]
  var judged_wrong: Set[RouteId]
  var staked_count: RouteId -> int

  pure def spendable_usdc(u: int): int =
    if (u > GAS_RESERVE) u - GAS_RESERVE else 0

  // Returns (swap_usdc, spend_unb) matching `coins::plan_auto_stake`.
  pure def plan_auto_stake(unb: int, usdc: int, bps: int): { swap_usdc: int, spend_unb: int } = {
    val sp = spendable_usdc(usdc)
    val total_unb = unb + sp * UNB_PER_CENT
    val target = (total_unb * bps) / 10000
    if (bps <= 0 or target <= 0) {
      { swap_usdc: 0, spend_unb: 0 }
    } else if (unb >= target) {
      { swap_usdc: 0, spend_unb: target }
    } else {
      val shortfall = target - unb
      val raw_need = (shortfall + UNB_PER_CENT - 1) / UNB_PER_CENT
      val need = if (raw_need > sp) sp else raw_need
      if (need < MIN_SWAP_USDC) {
        if (unb > 0) { swap_usdc: 0, spend_unb: unb }
        else { swap_usdc: 0, spend_unb: 0 }
      } else {
        { swap_usdc: need, spend_unb: target }
      }
    }
  }

  action init = {
    nondet start_usdc = oneOf(Set(0, 10, 25, 100, 1000, 5000))
    nondet start_unb = oneOf(Set(0, 50, 500))
    all {
      wallet_usdc' = start_usdc,
      initial_usdc' = start_usdc,
      held_unb' = start_unb,
      allowance' = 0,
      last_swap_usdc' = 0,
      listed' = Set(),
      credited' = NET_ROUTES,
      launched' = NET_ROUTES,
      called' = Set(),
      judged_right' = Set(),
      judged_wrong' = Set(),
      staked_count' = ROUTES.mapBy(_ => 0),
    }
  }

  // Own route: list + Listings.show + auto-swap + launch + stake in one flow.
  action list_and_launch(r: RouteId): bool = all {
    r.in(OWN_ROUTES),
    not(r.in(listed)),
    val plan = plan_auto_stake(held_unb, wallet_usdc, BPS)
    val unb_after_swap = held_unb + plan.swap_usdc * UNB_PER_CENT
    val spent = if (plan.spend_unb > unb_after_swap) unb_after_swap else plan.spend_unb
    all {
      listed' = listed.union(Set(r)),
      credited' = credited.union(Set(r)),
      wallet_usdc' = wallet_usdc - plan.swap_usdc,
      last_swap_usdc' = plan.swap_usdc,
      allowance' = 0,
      if (spent > 0) all {
        held_unb' = unb_after_swap - spent,
        launched' = launched.union(Set(r)),
        staked_count' = staked_count.set(r, staked_count.get(r) + 1),
      } else all {
        held_unb' = unb_after_swap,
        launched' = launched,
        staked_count' = staked_count,
      },
      initial_usdc' = initial_usdc,
      called' = called,
      judged_right' = judged_right,
      judged_wrong' = judged_wrong,
    }
  }

  // Agent calls another node's network route and reads content.
  action call_network_route(r: RouteId): bool = all {
    r.in(NET_ROUTES),
    called' = called.union(Set(r)),
    wallet_usdc' = wallet_usdc,
    initial_usdc' = initial_usdc,
    held_unb' = held_unb,
    allowance' = allowance,
    last_swap_usdc' = 0,
    listed' = listed,
    credited' = credited,
    launched' = launched,
    judged_right' = judged_right,
    judged_wrong' = judged_wrong,
    staked_count' = staked_count,
  }

  // Agent judges route "wrong": never stakes.
  action judge_wrong(r: RouteId): bool = all {
    r.in(NET_ROUTES),
    r.in(called),
    judged_wrong' = judged_wrong.union(Set(r)),
    wallet_usdc' = wallet_usdc,
    initial_usdc' = initial_usdc,
    held_unb' = held_unb,
    allowance' = allowance,
    last_swap_usdc' = 0,
    listed' = listed,
    credited' = credited,
    launched' = launched,
    called' = called,
    judged_right' = judged_right,
    staked_count' = staked_count,
  }

  // Agent judges route "right" after reading content: feedback-stakes 1% at most once per route.
  action judge_right_and_stake(r: RouteId): bool = all {
    r.in(NET_ROUTES),
    r.in(called),
    r.in(launched),
    judged_right' = judged_right.union(Set(r)),
    if (staked_count.get(r) > 0) all {
      // Once-per-route guard: already holds stake in this route's coin -> no second stake.
      wallet_usdc' = wallet_usdc,
      held_unb' = held_unb,
      last_swap_usdc' = 0,
      staked_count' = staked_count,
    } else {
      val plan = plan_auto_stake(held_unb, wallet_usdc, BPS)
      val unb_after_swap = held_unb + plan.swap_usdc * UNB_PER_CENT
      val spent = if (plan.spend_unb > unb_after_swap) unb_after_swap else plan.spend_unb
      all {
        wallet_usdc' = wallet_usdc - plan.swap_usdc,
        last_swap_usdc' = plan.swap_usdc,
        if (spent > 0) all {
          held_unb' = unb_after_swap - spent,
          staked_count' = staked_count.set(r, staked_count.get(r) + 1),
        } else all {
          held_unb' = unb_after_swap,
          staked_count' = staked_count,
        },
      }
    },
    initial_usdc' = initial_usdc,
    allowance' = 0,
    listed' = listed,
    credited' = credited,
    launched' = launched,
    called' = called,
    judged_wrong' = judged_wrong,
  }

  action step = {
    nondet r = oneOf(ROUTES)
    any {
      list_and_launch(r),
      call_network_route(r),
      judge_wrong(r),
      judge_right_and_stake(r),
    }
  }

  // Invariants
  val gas_reserve_preserved: bool =
    if (initial_usdc >= GAS_RESERVE) wallet_usdc >= GAS_RESERVE
    else wallet_usdc == initial_usdc

  val no_dust_swap: bool =
    last_swap_usdc == 0 or last_swap_usdc >= MIN_SWAP_USDC

  val once_per_route_stake: bool =
    ROUTES.forall(r => staked_count.get(r) <= 1)

  val read_before_feedback_stake: bool =
    NET_ROUTES.forall(r => staked_count.get(r) > 0 implies (r.in(called) and r.in(judged_right)))

  val launched_only_if_credited: bool =
    launched.subseteq(credited)

  val zero_leftover_allowance: bool =
    allowance == 0 and held_unb >= 0 and wallet_usdc >= 0

  val all_invariants: bool = and {
    gas_reserve_preserved,
    no_dust_swap,
    once_per_route_stake,
    read_before_feedback_stake,
    launched_only_if_credited,
    zero_leftover_allowance,
  }
}
