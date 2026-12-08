// Formal state-machine model for `decide.list-launch-and-use-to-own` and `decide.listing-budget-opt-in`
// (`coin.dev-buy` + `coin.use-to-own` + opt-in daily USDC listing budget + free $0 listing):
//   1. Listing posts a root (or uses the reserve poster), and when upfront spend is affordable and within any
//      opt-in daily USDC listing budget (`listing_budget_usdc`), shows on chain (`Listings.show`), swaps missing
//      USDC->UNB for 1% of spendable wallet balance (above gas reserve, above dust floor), launches the route
//      coin, and stakes it.
//   2. By default (`listing_budget_enabled == false`), the daily listing budget is unset/unlimited so the node
//      can list as many routes as qualify. When opted in (`listing_budget_enabled == true`), total daily USDC
//      spent on route listings (dev-buy + listing gas) never exceeds `listing_budget_usdc` for that day.
//   3. A $0 wallet (no spendable money) or a wallet whose opt-in daily listing budget is spent (including $0)
//      still lists routes for free without `Listings.show` or `coin.dev-buy` upfront spend so it earns USDC
//      directly via `Listings.showAndClaim`.
//   4. Calling another node's network route records that content was read; only after
//      `unbrowse_judge(verdict: "right")` does the node feedback-stake 1% of spendable balance, at most once
//      per route (skipped if already staked in that coin).
module coin_auto_stake {
  type RouteId = str

  pure val ROUTES: Set[RouteId] = Set("own_1", "own_2", "own_3", "own_4", "net_1", "net_2")
  pure val OWN_ROUTES: Set[RouteId] = Set("own_1", "own_2", "own_3", "own_4")
  pure val NET_ROUTES: Set[RouteId] = Set("net_1", "net_2")

  // Denominated in USDC cents (100 = $1.00) and UNB whole units (1:10 price for model).
  pure val GAS_RESERVE: int = 25       // $0.25 USDC kept for Arc gas
  pure val MIN_SWAP_USDC: int = 5      // $0.05 USDC dust floor
  pure val UNB_PER_CENT: int = 10      // 10 UNB per $0.01 USDC
  pure val BPS: int = 100              // 1% default share
  pure val LISTING_GAS_CENT: int = 1   // $0.01 modeled gas headroom for show + launch + stake

  var wallet_usdc: int
  var initial_usdc: int
  var held_unb: int
  var allowance: int
  var last_swap_usdc: int

  // Opt-in daily route-listing USDC budget state (`decide.listing-budget-opt-in`).
  var day: int
  var listing_budget_enabled: bool
  var listing_budget_usdc: int
  var listing_spent_today: int
  var last_listing_charge: int
  var budget_floor_today: int

  var listed: Set[RouteId]
  var free_listed: Set[RouteId]
  var credited: Set[RouteId]
  var launched: Set[RouteId]
  var called: Set[RouteId]
  var judged_right: Set[RouteId]
  var judged_wrong: Set[RouteId]
  var staked_count: RouteId -> int

  pure def spendable_usdc(u: int): int =
    if (u > GAS_RESERVE) u - GAS_RESERVE else 0

  pure def unb_to_usdc_ceil(unb: int): int =
    if (unb <= 0) 0 else (unb + UNB_PER_CENT - 1) / UNB_PER_CENT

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

  // Caps `plan_auto_stake` to `max_usdc` cents, matching `coins::cap_auto_stake`.
  pure def cap_auto_stake(unb: int, usdc: int, bps: int, max_usdc: int): { swap_usdc: int, spend_unb: int } = {
    if (max_usdc <= 0) {
      { swap_usdc: 0, spend_unb: 0 }
    } else {
      val plan = plan_auto_stake(unb, usdc, bps)
      val max_unb = max_usdc * UNB_PER_CENT
      val target = if (plan.spend_unb > max_unb) max_unb else plan.spend_unb
      if (target <= 0) {
        { swap_usdc: 0, spend_unb: 0 }
      } else if (unb >= target) {
        { swap_usdc: 0, spend_unb: target }
      } else {
        val sp = spendable_usdc(usdc)
        val shortfall = target - unb
        val raw_need = (shortfall + UNB_PER_CENT - 1) / UNB_PER_CENT
        val capped_sp = if (raw_need > sp) sp else raw_need
        val need = if (capped_sp > max_usdc) max_usdc else capped_sp
        if (need < MIN_SWAP_USDC) {
          val use_unb = if (unb > target) target else unb
          { swap_usdc: 0, spend_unb: use_unb }
        } else {
          { swap_usdc: need, spend_unb: target }
        }
      }
    }
  }

  // Plans a listing's upfront dev-buy + gas spend against the optional daily listing budget.
  // Matches `listing_budget::plan_dev_buy`.
  pure def plan_listing_dev_buy(
    unb: int,
    usdc: int,
    bps: int,
    budget_on: bool,
    budget_cents: int,
    spent_today: int
  ): { swap_usdc: int, spend_unb: int, charge_usdc: int, show_on_chain: bool } = {
    if (not(budget_on)) {
      val plan = plan_auto_stake(unb, usdc, bps)
      if (plan.spend_unb <= 0) {
        { swap_usdc: 0, spend_unb: 0, charge_usdc: 0, show_on_chain: false }
      } else {
        val charge = unb_to_usdc_ceil(plan.spend_unb) + LISTING_GAS_CENT
        { swap_usdc: plan.swap_usdc, spend_unb: plan.spend_unb, charge_usdc: charge, show_on_chain: true }
      }
    } else {
      val rem = if (budget_cents > spent_today) budget_cents - spent_today else 0
      val principal_cap = if (rem > LISTING_GAS_CENT) rem - LISTING_GAS_CENT else 0
      if (principal_cap <= 0) {
        { swap_usdc: 0, spend_unb: 0, charge_usdc: 0, show_on_chain: false }
      } else {
        val plan = cap_auto_stake(unb, usdc, bps, principal_cap)
        val charge = if (plan.spend_unb <= 0) 0 else unb_to_usdc_ceil(plan.spend_unb) + LISTING_GAS_CENT
        if (plan.spend_unb <= 0 or charge > rem) {
          { swap_usdc: 0, spend_unb: 0, charge_usdc: 0, show_on_chain: false }
        } else {
          { swap_usdc: plan.swap_usdc, spend_unb: plan.spend_unb, charge_usdc: charge, show_on_chain: true }
        }
      }
    }
  }

  action init = {
    nondet start_usdc = oneOf(Set(0, 10, 25, 100, 1000, 5000))
    nondet start_unb = oneOf(Set(0, 50, 500))
    nondet budget_on = oneOf(Set(false, true))
    nondet budget_cents = oneOf(Set(0, 10, 30, 100))
    all {
      wallet_usdc' = start_usdc,
      initial_usdc' = start_usdc,
      held_unb' = start_unb,
      allowance' = 0,
      last_swap_usdc' = 0,
      day' = 0,
      listing_budget_enabled' = budget_on,
      listing_budget_usdc' = if (budget_on) budget_cents else 0,
      listing_spent_today' = 0,
      last_listing_charge' = 0,
      budget_floor_today' = 0,
      listed' = Set(),
      free_listed' = Set(),
      credited' = NET_ROUTES,
      launched' = NET_ROUTES,
      called' = Set(),
      judged_right' = Set(),
      judged_wrong' = Set(),
      staked_count' = ROUTES.mapBy(_ => 0),
    }
  }

  // Own route: list freely when $0 or daily listing budget is spent; otherwise show + dev-buy within budget.
  action list_and_launch(r: RouteId): bool = all {
    r.in(OWN_ROUTES),
    not(r.in(listed)),
    val plan = plan_listing_dev_buy(held_unb, wallet_usdc, BPS, listing_budget_enabled, listing_budget_usdc, listing_spent_today)
    val unb_after_swap = held_unb + plan.swap_usdc * UNB_PER_CENT
    val spent = if (plan.spend_unb > unb_after_swap) unb_after_swap else plan.spend_unb
    all {
      listed' = listed.union(Set(r)),
      wallet_usdc' = wallet_usdc - plan.swap_usdc,
      last_swap_usdc' = plan.swap_usdc,
      allowance' = 0,
      if (plan.show_on_chain and spent > 0) all {
        credited' = credited.union(Set(r)),
        free_listed' = free_listed,
        held_unb' = unb_after_swap - spent,
        launched' = launched.union(Set(r)),
        staked_count' = staked_count.set(r, staked_count.get(r) + 1),
        listing_spent_today' = listing_spent_today + plan.charge_usdc,
        last_listing_charge' = plan.charge_usdc,
      } else all {
        // Free listing path: $0 wallet or daily listing budget reached -> no upfront spend, earns USDC via showAndClaim.
        credited' = credited,
        free_listed' = free_listed.union(Set(r)),
        held_unb' = unb_after_swap,
        launched' = launched,
        staked_count' = staked_count,
        listing_spent_today' = listing_spent_today,
        last_listing_charge' = 0,
      },
      initial_usdc' = initial_usdc,
      day' = day,
      listing_budget_enabled' = listing_budget_enabled,
      listing_budget_usdc' = listing_budget_usdc,
      budget_floor_today' = budget_floor_today,
      called' = called,
      judged_right' = judged_right,
      judged_wrong' = judged_wrong,
    }
  }

  // Owner opts in to, adjusts, or clears the daily listing budget mid-day.
  action configure_listing_budget(is_on: bool, new_budget: int): bool = all {
    new_budget >= 0,
    listing_budget_enabled' = is_on,
    listing_budget_usdc' = if (is_on) new_budget else 0,
    // Remember already-spent floor if owner lowers budget below what already happened today before opting in.
    budget_floor_today' = if (is_on and listing_spent_today > new_budget) listing_spent_today else budget_floor_today,
    last_listing_charge' = 0,
    last_swap_usdc' = 0,
    wallet_usdc' = wallet_usdc,
    initial_usdc' = initial_usdc,
    held_unb' = held_unb,
    allowance' = allowance,
    day' = day,
    listing_spent_today' = listing_spent_today,
    listed' = listed,
    free_listed' = free_listed,
    credited' = credited,
    launched' = launched,
    called' = called,
    judged_right' = judged_right,
    judged_wrong' = judged_wrong,
    staked_count' = staked_count,
  }

  // Next UTC day: daily listing spend resets to 0.
  action advance_day: bool = all {
    day < 3,
    day' = day + 1,
    listing_spent_today' = 0,
    last_listing_charge' = 0,
    budget_floor_today' = 0,
    last_swap_usdc' = 0,
    wallet_usdc' = wallet_usdc,
    initial_usdc' = initial_usdc,
    held_unb' = held_unb,
    allowance' = allowance,
    listing_budget_enabled' = listing_budget_enabled,
    listing_budget_usdc' = listing_budget_usdc,
    listed' = listed,
    free_listed' = free_listed,
    credited' = credited,
    launched' = launched,
    called' = called,
    judged_right' = judged_right,
    judged_wrong' = judged_wrong,
    staked_count' = staked_count,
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
    day' = day,
    listing_budget_enabled' = listing_budget_enabled,
    listing_budget_usdc' = listing_budget_usdc,
    listing_spent_today' = listing_spent_today,
    last_listing_charge' = 0,
    budget_floor_today' = budget_floor_today,
    listed' = listed,
    free_listed' = free_listed,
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
    day' = day,
    listing_budget_enabled' = listing_budget_enabled,
    listing_budget_usdc' = listing_budget_usdc,
    listing_spent_today' = listing_spent_today,
    last_listing_charge' = 0,
    budget_floor_today' = budget_floor_today,
    listed' = listed,
    free_listed' = free_listed,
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
    day' = day,
    listing_budget_enabled' = listing_budget_enabled,
    listing_budget_usdc' = listing_budget_usdc,
    listing_spent_today' = listing_spent_today,
    last_listing_charge' = 0,
    budget_floor_today' = budget_floor_today,
    listed' = listed,
    free_listed' = free_listed,
    credited' = credited,
    launched' = launched,
    called' = called,
    judged_wrong' = judged_wrong,
  }

  action step = {
    nondet r = oneOf(ROUTES)
    nondet b_on = oneOf(Set(false, true))
    nondet b_cap = oneOf(Set(0, 10, 50, 200))
    any {
      list_and_launch(r),
      configure_listing_budget(b_on, b_cap),
      advance_day,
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

  // Whenever an opt-in daily listing budget is active, no listing action may spend past it.
  // If an owner lowers the budget mid-day below prior spend (`budget_floor_today`), no further spend occurs.
  val daily_listing_budget_respected: bool =
    and {
      listing_spent_today >= 0,
      last_listing_charge >= 0,
      (listing_budget_enabled and last_listing_charge > 0) implies (listing_spent_today <= listing_budget_usdc),
      listing_budget_enabled implies (listing_spent_today <= if (listing_budget_usdc > budget_floor_today) listing_budget_usdc else budget_floor_today),
    }

  // Every route listed on the free path ($0 wallet or exhausted budget) is listed with no coin launch or upfront stake.
  val zero_money_or_exhausted_budget_lists_free: bool =
    and {
      free_listed.subseteq(listed),
      free_listed.forall(r => not(r.in(launched)) and staked_count.get(r) == 0),
    }

  val all_invariants: bool = and {
    gas_reserve_preserved,
    no_dust_swap,
    once_per_route_stake,
    read_before_feedback_stake,
    launched_only_if_credited,
    zero_leftover_allowance,
    daily_listing_budget_respected,
    zero_money_or_exhausted_budget_lists_free,
  }
}
